use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use indicatif::MultiProgress;
use std::time::Duration;
use tokio::sync::{Mutex, Semaphore};
use tokio::time::Instant;

use crate::cache::CacheDb;
use crate::cache::db::CachedPaperIdentity;
use crate::cli::{SyncArgs, parse_year_range};
use crate::conference;
use crate::scraper::build_http_client;
use crate::types::{
    Paper, PaperListEntry, compute_id, normalize_title_for_matching, publication_url_key, url_host,
};

pub mod progress;

use progress::SyncProgress;

/// グローバルレートリミッター
/// 前回のリクエストから最低 `interval` 秒空けることを保証する
#[derive(Clone)]
struct RateLimiter {
    last_request: Arc<Mutex<Instant>>,
    interval: Duration,
}

impl RateLimiter {
    fn new(interval: Duration) -> Self {
        Self {
            // 初回は即時実行可能にするため過去の時刻を設定
            last_request: Arc::new(Mutex::new(Instant::now() - interval)),
            interval,
        }
    }

    /// 次のリクエストが許可されるまで待機する
    async fn acquire(&self) {
        let mut last = self.last_request.lock().await;
        let elapsed = last.elapsed();
        if elapsed < self.interval {
            tokio::time::sleep(self.interval - elapsed).await;
        }
        *last = Instant::now();
    }
}

/// tokio::spawn に渡すための設定値
#[derive(Clone)]
struct SyncConfig {
    year: Option<String>,
    incremental: bool,
    force: bool,
    jobs: usize,
    checkpoint: usize,
}

pub async fn run_sync(args: &SyncArgs, cache_dir: &Path) -> Result<()> {
    let interval = Duration::from_secs_f64(args.interval);

    // conference が空の場合はエラー
    if args.conference.is_empty() {
        anyhow::bail!("At least one conference must be specified with --conference");
    }

    // Build scrapers for all requested conferences
    let scrapers: Vec<Arc<dyn conference::ConferenceScraper>> = args
        .conference
        .iter()
        .map(|id| conference::get_scraper(id, interval))
        .collect::<Result<_>>()?;

    // 単一会議の場合はそのまま実行（オーバーヘッド回避）
    if scrapers.len() == 1 {
        let scraper = scrapers.into_iter().next().unwrap();
        let rate_limiter = RateLimiter::new(interval);
        let multi = Arc::new(MultiProgress::new());
        let config = SyncConfig {
            year: args.year.clone(),
            incremental: args.incremental,
            force: args.force,
            jobs: args.jobs,
            checkpoint: args.checkpoint,
        };
        return run_sync_single(scraper, &config, cache_dir, rate_limiter, multi).await;
    }

    // Group rate limiters by backend_id
    let mut rate_limiters: HashMap<String, RateLimiter> = HashMap::new();
    for scraper in &scrapers {
        rate_limiters
            .entry(scraper.backend_id().to_string())
            .or_insert_with(|| RateLimiter::new(interval));
    }

    let config = SyncConfig {
        year: args.year.clone(),
        incremental: args.incremental,
        force: args.force,
        jobs: args.jobs,
        checkpoint: args.checkpoint,
    };

    let multi = Arc::new(MultiProgress::new());

    // Spawn one task per conference
    let mut handles = Vec::new();
    for scraper in scrapers {
        let limiter = rate_limiters[scraper.backend_id()].clone();
        let config = config.clone();
        let cache_dir = cache_dir.to_path_buf();
        let conf_name = scraper.name().to_string();
        let multi = Arc::clone(&multi);

        let handle = tokio::spawn(async move {
            run_sync_single(scraper, &config, &cache_dir, limiter, multi).await
        });
        handles.push((conf_name, handle));
    }

    // Collect results, report errors
    let mut had_error = false;
    for (name, handle) in handles {
        match handle.await? {
            Ok(()) => tracing::info!("{} sync completed", name),
            Err(e) => {
                tracing::error!("{} sync failed: {}", name, e);
                had_error = true;
            }
        }
    }

    if had_error {
        anyhow::bail!("One or more conference syncs failed. See errors above.");
    }

    Ok(())
}

/// `--incremental` でも，完了済みの年の一覧を取り直すか．
///
/// 開催直後の年は，取得元に一部しか載っていない段階で同期して «完了» になることがある
/// （例: NeurIPS 2025 を Creative AI トラックの 64 件だけで完了にした．2026-10-11）．
/// そのため今年と前年は完了済みでも一覧を取り直し，未取得の論文があれば差分だけを取る．
/// 新しい論文が無ければ下の «pending が空» の経路で完了のまま終わる．
/// それより古い年は変わらないものとして飛ばす（毎回の一覧取得を増やさないため）．
fn recheck_completed_year(year: u16, current_year: u16) -> bool {
    year.saturating_add(1) >= current_year
}

#[derive(Debug, PartialEq, Eq)]
struct YearSelection {
    years: Vec<u16>,
    missing_recent: Vec<u16>,
}

/// スクレイパーが提示した年と `--year` から，実際の対象年と直近年の欠落を選ぶ．
fn select_target_years(
    offered: &[u16],
    requested_range: Option<&str>,
    current_year: u16,
) -> Result<YearSelection> {
    let Some(requested_range) = requested_range else {
        return Ok(YearSelection {
            years: offered.to_vec(),
            missing_recent: Vec::new(),
        });
    };

    let requested = parse_year_range(requested_range)?;
    let requested_set: HashSet<u16> = requested.iter().copied().collect();
    let offered_set: HashSet<u16> = offered.iter().copied().collect();
    let previous_year = current_year.saturating_sub(1);
    let missing_recent = requested
        .into_iter()
        .filter(|year| {
            (*year == current_year || *year == previous_year) && !offered_set.contains(year)
        })
        .collect();
    let years = offered
        .iter()
        .copied()
        .filter(|year| requested_set.contains(year))
        .collect();
    Ok(YearSelection {
        years,
        missing_recent,
    })
}

/// まだ保存していない論文か．題 ID が同じ年に既にあるか，一意な論文 URL が同じ会議の
/// どこかの年に既にあれば保存済みとみなす（取得元を替えて題の表記が変わっても二重に入れない．MYTASK-3730）．
fn is_pending(
    entry: &PaperListEntry,
    fetched_ids: &HashSet<String>,
    known_url_keys: &HashSet<String>,
) -> bool {
    if fetched_ids.contains(&compute_id(&entry.title)) {
        return false;
    }
    !publication_url_key(&entry.detail_url).is_some_and(|key| known_url_keys.contains(&key))
}

#[derive(Debug, Default)]
struct CrossSourceTitleIndex {
    cached_hosts_by_title: HashMap<String, HashSet<String>>,
}

impl CrossSourceTitleIndex {
    fn new(entries: &[PaperListEntry], cached_papers: &[CachedPaperIdentity]) -> Self {
        let current_ids: HashSet<String> = entries
            .iter()
            .map(|entry| compute_id(&entry.title))
            .collect();
        let mut current_ids_by_title: HashMap<String, HashSet<String>> = HashMap::new();
        for entry in entries {
            let title = normalize_title_for_matching(&entry.title);
            if !title.is_empty() {
                current_ids_by_title
                    .entry(title)
                    .or_default()
                    .insert(compute_id(&entry.title));
            }
        }

        let ambiguous_titles: HashSet<&str> = current_ids_by_title
            .iter()
            .filter_map(|(title, ids)| (ids.len() >= 2).then_some(title.as_str()))
            .collect();
        let mut cached_hosts_by_title: HashMap<String, HashSet<String>> = HashMap::new();
        for paper in cached_papers {
            let title = normalize_title_for_matching(&paper.title);
            if title.is_empty()
                || ambiguous_titles.contains(title.as_str())
                || current_ids.contains(&paper.id)
            {
                continue;
            }
            if let Some(host) = url_host(&paper.url) {
                cached_hosts_by_title.entry(title).or_default().insert(host);
            }
        }

        Self {
            cached_hosts_by_title,
        }
    }
}

/// 題名が同じで，現在の取得元とは別ホストに保存済みの論文か．
fn is_cross_source_title_duplicate(title: &str, url: &str, index: &CrossSourceTitleIndex) -> bool {
    let title = normalize_title_for_matching(title);
    if title.is_empty() {
        return false;
    }
    let Some(host) = url_host(url) else {
        return false;
    };
    index
        .cached_hosts_by_title
        .get(&title)
        .is_some_and(|cached_hosts| cached_hosts.iter().any(|cached| cached != &host))
}

struct PendingSelection {
    entries: Vec<PaperListEntry>,
    title_index: CrossSourceTitleIndex,
    cross_source_title_duplicates: usize,
}

fn select_pending_entries(
    entries: Vec<PaperListEntry>,
    fetched_ids: &HashSet<String>,
    known_url_keys: &HashSet<String>,
    cached_papers: &[CachedPaperIdentity],
) -> PendingSelection {
    let title_index = CrossSourceTitleIndex::new(&entries, cached_papers);
    let mut cross_source_title_duplicates = 0;
    let entries = entries
        .into_iter()
        .filter(|entry| {
            if !is_pending(entry, fetched_ids, known_url_keys) {
                return false;
            }
            if is_cross_source_title_duplicate(&entry.title, &entry.detail_url, &title_index) {
                cross_source_title_duplicates += 1;
                return false;
            }
            true
        })
        .collect();
    PendingSelection {
        entries,
        title_index,
        cross_source_title_duplicates,
    }
}

fn log_cross_source_title_duplicates(conference: &str, year: u16, count: usize) {
    if count > 0 {
        tracing::info!(
            "[{}] Year {}: skipped {} papers matched by title from another source",
            conference,
            year,
            count
        );
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SaveDuplicateCounts {
    publication_urls: usize,
    cross_source_titles: usize,
}

/// 保存する直前に，既存の URL 判定を優先して重複を除く．残した論文の URL キーは
/// 集合に足し，同じバッチの重複も除く．
fn drop_known_publications(
    papers: &mut Vec<Paper>,
    known_url_keys: &mut HashSet<String>,
    title_index: &CrossSourceTitleIndex,
) -> SaveDuplicateCounts {
    let mut duplicates = SaveDuplicateCounts::default();
    papers.retain(|paper| {
        let url_key = publication_url_key(&paper.url);
        if url_key
            .as_ref()
            .is_some_and(|key| known_url_keys.contains(key))
        {
            duplicates.publication_urls += 1;
            return false;
        }
        if is_cross_source_title_duplicate(&paper.title, &paper.url, title_index) {
            duplicates.cross_source_titles += 1;
            return false;
        }
        if let Some(key) = url_key {
            known_url_keys.insert(key);
        }
        true
    });
    duplicates
}

fn reconcile_paper_year(paper: &mut Paper, sync_year: u16) -> bool {
    if paper.year == sync_year {
        return false;
    }

    paper.year = sync_year;
    true
}

async fn run_sync_single(
    scraper: Arc<dyn conference::ConferenceScraper>,
    config: &SyncConfig,
    cache_dir: &Path,
    rate_limiter: RateLimiter,
    multi: Arc<MultiProgress>,
) -> Result<()> {
    let client = build_http_client()?;
    let mut db = CacheDb::open(cache_dir)?;

    tracing::info!("Syncing {} papers...", scraper.name());

    // Get available years
    let all_years = scraper.fetch_years(&client).await?;
    let selection = select_target_years(
        &all_years,
        config.year.as_deref(),
        conference::current_year(),
    )?;
    let years = selection.years;

    tracing::info!("[{}] Target years: {:?}", scraper.name(), years);

    let mut progress = SyncProgress::with_shared(multi, scraper.name());
    for year in selection.missing_recent {
        progress.warn(&format!(
            "Requested year {year} is not offered by the scraper, skipping"
        ));
    }
    progress.start_years(years.len() as u64);

    // 取りこぼした年（一覧を取れなかった年・論文の取得に失敗した年）．最後にまとめて失敗として返す
    let mut incomplete: Vec<String> = Vec::new();

    for year in &years {
        // Check if already completed
        if config.incremental
            && db.is_year_completed(scraper.id(), *year)?
            && !recheck_completed_year(*year, conference::current_year())
        {
            progress.skip_year(*year, "--incremental");
            continue;
        }

        // Force mode: clear existing data
        if config.force {
            db.clear_year(scraper.id(), *year)?;
            progress.log(&format!("Year {} cleared (--force)", year));
        }

        progress.log(&format!("Fetching paper list for {}...", year));
        let paper_entries = match scraper.fetch_paper_list(&client, *year).await {
            Ok(entries) => entries,
            Err(e) => {
                progress.warn(&format!(
                    "Failed to fetch paper list for {}: {:#}, skipping",
                    year, e
                ));
                incomplete.push(format!("{} (paper list: {:#})", year, e));
                progress.finish_year();
                continue;
            }
        };
        let total = paper_entries.len();

        // 一覧が空の年（未開催・未公開）は completed にしない．
        // completed にすると，公開後も --incremental で永久に飛ばされる．
        if total == 0 {
            progress.warn(&format!(
                "No papers listed for {} (not yet published?), not marking completed",
                year
            ));
            progress.finish_year();
            continue;
        }

        // 同年の題 ID，同じ会議の一意な論文 URL，または取得元をまたぐ同年同題の論文を除く
        let fetched_ids = db.fetched_ids(scraper.id(), *year)?;
        let mut known_url_keys = db.publication_url_keys(scraper.id())?;
        let cached_papers = db.cached_paper_identities(scraper.id(), *year)?;
        let selection =
            select_pending_entries(paper_entries, &fetched_ids, &known_url_keys, &cached_papers);
        let pending = selection.entries;
        let title_index = selection.title_index;
        let mut cross_source_title_duplicates = selection.cross_source_title_duplicates;
        let already_fetched = total - pending.len();

        progress.log(&format!(
            "Year {}: {} total, {} already fetched, {} to fetch",
            year,
            total,
            already_fetched,
            pending.len()
        ));

        if pending.is_empty() {
            log_cross_source_title_duplicates(scraper.id(), *year, cross_source_title_duplicates);
            let total_count = db.fetched_ids(scraper.id(), *year)?.len();
            db.mark_completed(scraper.id(), *year, total_count)?;
            progress.finish_year();
            continue;
        }

        let skipped = already_fetched as u64;
        let paper_bar = progress.start_papers(*year, pending.len() as u64, skipped);

        // Process in checkpoint-sized chunks
        let semaphore = Arc::new(Semaphore::new(config.jobs));
        let mut failed_papers = 0usize;

        for chunk in pending.chunks(config.checkpoint) {
            let mut handles = Vec::new();

            for entry in chunk {
                let permit = semaphore.clone().acquire_owned().await?;
                let client = client.clone();
                let entry = entry.clone();
                let scraper = Arc::clone(&scraper);
                let limiter = rate_limiter.clone();

                let local = scraper.details_are_local();
                let handle = tokio::spawn(async move {
                    if !local {
                        limiter.acquire().await;
                    }
                    let result = scraper.fetch_paper_detail(&client, &entry).await;
                    drop(permit);
                    result
                });
                handles.push(handle);
            }

            let mut buffer = Vec::new();
            let mut errors = Vec::new();
            for handle in handles {
                match handle.await? {
                    Ok(mut paper) => {
                        let scraper_year = paper.year;
                        if reconcile_paper_year(&mut paper, *year) {
                            progress.warn(&format!(
                                "Paper year mismatch for '{}': scraper returned {}, using sync year {}",
                                paper.title, scraper_year, year
                            ));
                        }
                        buffer.push(paper);
                        paper_bar.inc(1);
                    }
                    Err(e) => {
                        errors.push(format!("{}", e));
                        paper_bar.inc(1);
                    }
                }
            }

            for err in &errors {
                progress.warn(&format!("Failed to fetch paper ({}): {}", year, err));
            }
            failed_papers += errors.len();

            let duplicates =
                drop_known_publications(&mut buffer, &mut known_url_keys, &title_index);
            cross_source_title_duplicates += duplicates.cross_source_titles;
            if duplicates.publication_urls > 0 {
                progress.log(&format!(
                    "Year {}: skipped {} papers whose publication URL is already cached",
                    year, duplicates.publication_urls
                ));
            }
            let inserted = db.insert_papers(&buffer)?;
            tracing::debug!(
                "Checkpoint: inserted {} papers for {}/{}",
                inserted,
                scraper.id(),
                year
            );
        }

        paper_bar.finish_with_message("done");
        log_cross_source_title_duplicates(scraper.id(), *year, cross_source_title_duplicates);

        let total_count = db.fetched_ids(scraper.id(), *year)?.len();
        // 取れなかった論文がある年は completed にしない（--incremental で次回その分だけ取り直す）
        if failed_papers > 0 {
            progress.warn(&format!(
                "Year {} incomplete: {} of {} papers failed, not marking completed",
                year,
                failed_papers,
                pending.len()
            ));
            incomplete.push(format!(
                "{} ({} of {} papers failed)",
                year,
                failed_papers,
                pending.len()
            ));
            progress.finish_year();
            continue;
        }
        db.mark_completed(scraper.id(), *year, total_count)?;
        progress.log(&format!("Year {} completed: {} papers", year, total_count));
        progress.finish_year();
    }

    progress.finish();
    incomplete_result(scraper.name(), &incomplete)
}

/// 取りこぼした年があれば，その一覧を持つエラーにする（終了コードを 0 にしないため）．
fn incomplete_result(name: &str, incomplete: &[String]) -> Result<()> {
    if incomplete.is_empty() {
        tracing::info!("Sync completed for {}", name);
        return Ok(());
    }
    anyhow::bail!(
        "{}: {} year(s) incomplete: {}",
        name,
        incomplete.len(),
        incomplete.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::db::CachedPaperIdentity;
    use crate::conference::ConferenceScraper;
    use anyhow::Result;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sample_paper(year: u16) -> crate::types::Paper {
        crate::types::Paper {
            id: compute_id("Test Paper"),
            conference: "test-conf".to_string(),
            year,
            title: "Test Paper".to_string(),
            authors: vec!["Test Author".to_string()],
            r#abstract: "Test abstract".to_string(),
            url: "https://example.com/paper".to_string(),
            pdf_url: None,
            categories: Vec::new(),
            hash: "test-hash".to_string(),
        }
    }

    #[test]
    fn reconcile_zero_paper_year_with_sync_year() {
        let mut paper = sample_paper(0);

        assert!(reconcile_paper_year(&mut paper, 2019));
        assert_eq!(paper.year, 2019);
    }

    #[test]
    fn reconcile_matching_paper_year_keeps_year() {
        let mut paper = sample_paper(2019);

        assert!(!reconcile_paper_year(&mut paper, 2019));
        assert_eq!(paper.year, 2019);
    }

    fn entry(title: &str, url: &str) -> PaperListEntry {
        PaperListEntry {
            title: title.to_string(),
            authors: vec![],
            detail_url: url.to_string(),
            track: None,
        }
    }

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn cached(id: &str, title: &str, url: &str) -> CachedPaperIdentity {
        CachedPaperIdentity {
            id: id.to_string(),
            title: title.to_string(),
            url: url.to_string(),
        }
    }

    fn title_index(
        entries: &[PaperListEntry],
        cached_papers: &[CachedPaperIdentity],
    ) -> CrossSourceTitleIndex {
        CrossSourceTitleIndex::new(entries, cached_papers)
    }

    #[test]
    fn cross_source_title_match_ignores_case_and_repeated_whitespace() {
        let entries = vec![entry("A  MIXED\tTitle", "https://papers.new.example/paper")];
        let index = title_index(
            &entries,
            &[cached(
                "old-id",
                "a mixed title",
                "https://openreview.net/forum?id=old",
            )],
        );

        assert!(is_cross_source_title_duplicate(
            &entries[0].title,
            &entries[0].detail_url,
            &index
        ));
    }

    #[test]
    fn punctuation_difference_is_not_a_cross_source_title_match() {
        let entries = vec![entry("Model A", "https://new.example/paper")];
        let index = title_index(
            &entries,
            &[cached("old-id", "Model-A", "https://old.example/paper")],
        );

        assert!(!is_cross_source_title_duplicate(
            &entries[0].title,
            &entries[0].detail_url,
            &index
        ));
    }

    #[test]
    fn same_or_unknown_source_is_not_a_cross_source_title_match() {
        let same_host = vec![entry("Same Title", "https://OLD.example/new-path")];
        let missing_url = vec![entry("Same Title", "")];
        let missing_cached_url = vec![entry("Same Title", "https://new.example/paper")];
        let empty_title = vec![entry(" \n\t ", "https://new.example/paper")];
        let stored = [cached(
            "old-id",
            "same title",
            "https://old.example/old-path",
        )];

        let same_host_index = title_index(&same_host, &stored);
        assert!(!is_cross_source_title_duplicate(
            &same_host[0].title,
            &same_host[0].detail_url,
            &same_host_index
        ));

        let missing_url_index = title_index(&missing_url, &stored);
        assert!(!is_cross_source_title_duplicate(
            &missing_url[0].title,
            &missing_url[0].detail_url,
            &missing_url_index
        ));

        let missing_cached_url_index =
            title_index(&missing_cached_url, &[cached("old-id", "same title", "")]);
        assert!(!is_cross_source_title_duplicate(
            &missing_cached_url[0].title,
            &missing_cached_url[0].detail_url,
            &missing_cached_url_index
        ));

        let empty_title_index = title_index(
            &empty_title,
            &[cached("old-id", " \t ", "https://old.example/paper")],
        );
        assert!(!is_cross_source_title_duplicate(
            &empty_title[0].title,
            &empty_title[0].detail_url,
            &empty_title_index
        ));
    }

    #[test]
    fn stored_paper_still_present_in_current_list_disables_title_rule() {
        let entries = vec![
            entry("Original Title", "https://old.example/current"),
            entry(" original title ", "https://new.example/current"),
        ];
        let stored = [cached(
            &compute_id("Original Title"),
            "Original Title",
            "https://old.example/stored",
        )];
        let index = title_index(&entries, &stored);

        assert!(!is_cross_source_title_duplicate(
            &entries[1].title,
            &entries[1].detail_url,
            &index
        ));
    }

    #[test]
    fn ambiguous_normalized_title_in_current_list_disables_title_rule() {
        let entries = vec![
            entry("Ambiguous Title", "https://new.example/one"),
            entry(" ambiguous  title ", "https://new.example/two"),
        ];
        let index = title_index(
            &entries,
            &[cached(
                "old-id",
                "AMBIGUOUS TITLE",
                "https://old.example/stored",
            )],
        );

        assert!(!is_cross_source_title_duplicate(
            &entries[0].title,
            &entries[0].detail_url,
            &index
        ));
        assert!(!is_cross_source_title_duplicate(
            &entries[1].title,
            &entries[1].detail_url,
            &index
        ));
    }

    #[test]
    fn final_paper_url_uses_the_same_cross_source_title_rule() {
        let entries = vec![entry("new title", "https://old.example/listing")];
        let index = title_index(
            &entries,
            &[cached("old-id", "New Title", "https://old.example/stored")],
        );

        assert!(!is_cross_source_title_duplicate(
            &entries[0].title,
            &entries[0].detail_url,
            &index
        ));
        assert!(is_cross_source_title_duplicate(
            "new title",
            "https://new.example/final",
            &index
        ));
    }

    #[test]
    fn pending_selection_counts_only_cross_source_title_duplicates() {
        let entries = vec![
            entry("Known ID", "https://new.example/known-id"),
            entry("Known DOI", "https://doi.org/10.1/known"),
            entry("title from new source", "https://new.example/title"),
            entry("Genuinely New", "https://new.example/new"),
        ];
        let fetched_ids = set(&[&compute_id("Known ID")]);
        let known_urls = set(&["https://doi.org/10.1/known"]);
        let stored = [cached(
            "old-id",
            "Title From New Source",
            "https://old.example/title",
        )];

        let selection = select_pending_entries(entries, &fetched_ids, &known_urls, &stored);

        assert_eq!(selection.entries.len(), 1);
        assert_eq!(selection.entries[0].title, "Genuinely New");
        assert_eq!(selection.cross_source_title_duplicates, 1);
    }

    #[test]
    fn final_papers_are_removed_by_the_cross_source_title_rule() {
        let entries = vec![entry("new title", "https://old.example/listing")];
        let index = title_index(
            &entries,
            &[cached("old-id", "New Title", "https://old.example/stored")],
        );
        let mut papers = vec![Paper {
            id: compute_id("new title"),
            title: "new title".to_string(),
            url: "https://new.example/final".to_string(),
            ..sample_paper(2026)
        }];

        let duplicates = drop_known_publications(&mut papers, &mut HashSet::new(), &index);
        assert_eq!(duplicates.cross_source_titles, 1);
        assert_eq!(duplicates.publication_urls, 0);
        assert!(papers.is_empty());
    }

    #[test]
    fn final_publication_url_match_takes_priority_over_the_title_rule() {
        let entries = vec![entry("new title", "https://old.example/listing")];
        let index = title_index(
            &entries,
            &[cached("old-id", "New Title", "https://old.example/stored")],
        );
        let mut papers = vec![Paper {
            id: compute_id("new title"),
            title: "new title".to_string(),
            url: "https://doi.org/10.1/known".to_string(),
            ..sample_paper(2026)
        }];
        let mut known_urls = set(&["https://doi.org/10.1/known"]);

        let duplicates = drop_known_publications(&mut papers, &mut known_urls, &index);

        assert_eq!(duplicates.publication_urls, 1);
        assert_eq!(duplicates.cross_source_titles, 0);
        assert!(papers.is_empty());
    }

    struct SourceSwitchScraper {
        detail_calls: AtomicUsize,
    }

    #[async_trait]
    impl ConferenceScraper for SourceSwitchScraper {
        fn id(&self) -> &str {
            "test-conf"
        }

        fn name(&self) -> &str {
            "Test Conference"
        }

        fn backend_id(&self) -> &str {
            "test-backend"
        }

        async fn fetch_years(&self, _client: &reqwest::Client) -> Result<Vec<u16>> {
            Ok(vec![2026])
        }

        async fn fetch_paper_list(
            &self,
            _client: &reqwest::Client,
            _year: u16,
        ) -> Result<Vec<PaperListEntry>> {
            Ok(vec![entry(
                "source switch paper",
                "https://old.example/listing",
            )])
        }

        async fn fetch_paper_detail(
            &self,
            _client: &reqwest::Client,
            entry: &PaperListEntry,
        ) -> Result<Paper> {
            self.detail_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Paper {
                id: compute_id(&entry.title),
                conference: self.id().to_string(),
                year: 2026,
                title: entry.title.clone(),
                authors: Vec::new(),
                r#abstract: String::new(),
                url: "https://new.example/final".to_string(),
                pdf_url: None,
                categories: Vec::new(),
                hash: "new-hash".to_string(),
            })
        }

        fn details_are_local(&self) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn syncing_twice_after_a_source_switch_does_not_add_a_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = CacheDb::open(dir.path()).unwrap();
        db.insert_papers(&[Paper {
            id: compute_id("Source Switch Paper"),
            conference: "test-conf".to_string(),
            year: 2026,
            title: "Source Switch Paper".to_string(),
            authors: Vec::new(),
            r#abstract: String::new(),
            url: "https://old.example/stored".to_string(),
            pdf_url: None,
            categories: Vec::new(),
            hash: "old-hash".to_string(),
        }])
        .unwrap();
        drop(db);

        let scraper = Arc::new(SourceSwitchScraper {
            detail_calls: AtomicUsize::new(0),
        });
        let config = SyncConfig {
            year: Some("2026".to_string()),
            incremental: false,
            force: false,
            jobs: 1,
            checkpoint: 1,
        };

        for _ in 0..2 {
            run_sync_single(
                scraper.clone(),
                &config,
                dir.path(),
                RateLimiter::new(Duration::ZERO),
                Arc::new(MultiProgress::new()),
            )
            .await
            .unwrap();
        }

        let db = CacheDb::open(dir.path()).unwrap();
        let papers = db.load_papers(Some("test-conf"), Some(&[2026])).unwrap();
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "Source Switch Paper");
        assert_eq!(scraper.detail_calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn same_doi_with_different_title_is_not_pending() {
        // 既存の行 (OpenAlex 由来) は `&amp;` と `<i>` を持ち，Crossref 側は正規化した題で来る
        let fetched_ids = set(&[&compute_id("Catch &amp; <i>Heal</i>")]);
        let known_urls = set(&["https://doi.org/10.1177/abc"]);
        let e = entry("Catch & Heal", "https://doi.org/10.1177/ABC");
        assert!(!is_pending(&e, &fetched_ids, &known_urls));

        let mut papers = vec![Paper {
            url: "https://doi.org/10.1177/ABC".to_string(),
            title: "Catch & Heal".to_string(),
            ..sample_paper(2026)
        }];
        let mut known = known_urls.clone();
        let duplicates =
            drop_known_publications(&mut papers, &mut known, &CrossSourceTitleIndex::default());
        assert_eq!(duplicates.publication_urls, 1);
        assert!(papers.is_empty());
    }

    #[test]
    fn new_doi_is_pending_and_duplicates_in_one_batch_are_dropped() {
        let known_urls = set(&["https://doi.org/10.1177/abc"]);
        let e = entry("New Paper", "https://doi.org/10.1177/new");
        assert!(is_pending(&e, &HashSet::new(), &known_urls));

        let paper = |title: &str, url: &str| Paper {
            title: title.to_string(),
            url: url.to_string(),
            ..sample_paper(2026)
        };
        let mut papers = vec![
            paper("New Paper", "https://doi.org/10.1177/new"),
            paper("New paper (again)", "https://doi.org/10.1177/NEW"),
        ];
        let mut known = known_urls.clone();
        let duplicates =
            drop_known_publications(&mut papers, &mut known, &CrossSourceTitleIndex::default());
        assert_eq!(duplicates.publication_urls, 1);
        assert_eq!(papers.len(), 1);
        assert_eq!(papers[0].title, "New Paper");
    }

    #[test]
    fn same_openreview_id_with_different_title_is_not_pending() {
        let known_urls = set(&["openreview:AbC_123"]);

        assert!(!is_pending(
            &entry(
                "Title from MiniConf",
                "https://openreview.net/forum?id=AbC_123&noteId=reply-1"
            ),
            &HashSet::new(),
            &known_urls
        ));
        assert!(is_pending(
            &entry(
                "A genuinely different paper",
                "https://openreview.net/forum?id=abc_123"
            ),
            &HashSet::new(),
            &known_urls
        ));
    }

    #[test]
    fn duplicate_openreview_ids_in_one_batch_are_dropped_case_sensitively() {
        let paper = |title: &str, url: &str| Paper {
            title: title.to_string(),
            url: url.to_string(),
            ..sample_paper(2026)
        };
        let mut papers = vec![
            paper("First title", "https://openreview.net/forum?id=AbC_123"),
            paper(
                "Different title",
                "https://openreview.net/forum?id=AbC_123&noteId=reply-1",
            ),
            paper(
                "Case-distinct ID",
                "https://openreview.net/forum?id=abc_123",
            ),
        ];

        let duplicates = drop_known_publications(
            &mut papers,
            &mut HashSet::new(),
            &CrossSourceTitleIndex::default(),
        );
        assert_eq!(duplicates.publication_urls, 1);
        assert_eq!(papers.len(), 2);
        assert_eq!(papers[0].title, "First title");
        assert_eq!(papers[1].title, "Case-distinct ID");
    }

    #[test]
    fn papers_without_unique_publication_url_are_judged_by_title_id_only() {
        let fetched_ids = set(&[&compute_id("Known Title")]);
        let known_urls = set(&["https://doi.org/10.1/x"]);
        let known = entry("Known Title", "");
        let other = entry("Other Title", "");
        assert!(!is_pending(&known, &fetched_ids, &known_urls));
        assert!(is_pending(&other, &fetched_ids, &known_urls));
        // 論文を一意に指さない URL（会議の頁など）は照合に使わない
        assert!(is_pending(
            &entry("Other Title", "https://example.com/program"),
            &fetched_ids,
            &set(&["https://example.com/program"])
        ));

        let mut papers = vec![
            Paper {
                url: String::new(),
                ..sample_paper(2026)
            },
            Paper {
                url: String::new(),
                ..sample_paper(2026)
            },
        ];
        let mut known = known_urls.clone();
        let duplicates =
            drop_known_publications(&mut papers, &mut known, &CrossSourceTitleIndex::default());
        assert_eq!(duplicates, SaveDuplicateCounts::default());
        assert_eq!(papers.len(), 2);
    }

    #[test]
    fn reconcile_different_nonzero_paper_year_with_sync_year() {
        let mut paper = sample_paper(2018);

        assert!(reconcile_paper_year(&mut paper, 2019));
        assert_eq!(paper.year, 2019);
    }

    #[test]
    fn recheck_only_current_and_previous_year() {
        assert!(recheck_completed_year(2026, 2026));
        assert!(recheck_completed_year(2025, 2026));
        assert!(!recheck_completed_year(2024, 2026));
        assert!(!recheck_completed_year(1990, 2026));
        // 来年の回（年の範囲に入ることは無いが）も取り直す側に倒す
        assert!(recheck_completed_year(2027, 2026));
    }

    #[test]
    fn incomplete_years_make_the_sync_fail() {
        assert!(incomplete_result("ePrint", &[]).is_ok());
        let err = incomplete_result(
            "ePrint",
            &[
                "2008 (paper list: HTTP 429)".into(),
                "2009 (3 of 500 papers failed)".into(),
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(err.starts_with("ePrint: 2 year(s) incomplete"), "{}", err);
        assert!(err.contains("2008 (paper list: HTTP 429)"), "{}", err);
        assert!(err.contains("2009 (3 of 500 papers failed)"), "{}", err);
    }

    #[test]
    fn selecting_requested_years_reports_only_missing_recent_years() {
        let selection = select_target_years(&[2022, 2024], Some("2022-2026"), 2026).unwrap();
        assert_eq!(selection.years, vec![2022, 2024]);
        assert_eq!(selection.missing_recent, vec![2025, 2026]);

        let old_only = select_target_years(&[2024], Some("2022-2024"), 2026).unwrap();
        assert_eq!(old_only.years, vec![2024]);
        assert!(old_only.missing_recent.is_empty());
    }

    #[test]
    fn selecting_without_year_filter_keeps_scraper_years() {
        let selection = select_target_years(&[2024, 2026], None, 2026).unwrap();
        assert_eq!(selection.years, vec![2024, 2026]);
        assert!(selection.missing_recent.is_empty());
    }
}
