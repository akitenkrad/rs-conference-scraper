pub mod api;

use anyhow::{Result, bail};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::types::{Paper, PaperListEntry, compute_id};

/// Crossref の公開プール（匿名）の上限に収まる間隔
const DEFAULT_INTERVAL: Duration = Duration::from_millis(200);

/// Crossref に名乗る User-Agent．連絡先（mailto）は付けない
const USER_AGENT: &str = "conf-scraper/0.1";

pub(crate) fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap_or_default()
}

/// Crossref REST API (`/journals/{ISSN}/works`) を ISSN ごとに叩くジャーナルスクレイパー．
///
/// OpenAlex は API キーなしだと 1 日の無料枠が同期の途中で尽きる（2026-12-02，MYTASK-3730）ため，
/// 論文誌の一覧は Crossref から取る．
pub struct CrossrefScraper {
    conf_id: String,
    conf_name: String,
    /// 引く ISSN（印刷版・電子版など）．先頭は `new` に渡したもの．DOI で重複を除く
    issns: Vec<String>,
    year_range: (u16, u16),
    interval: Duration,
    /// Crossref 用のクライアント（User-Agent を汎用の名前にするため，sync の共有クライアントとは分ける）
    http: reqwest::Client,
    /// 年 → (論文 ID → 論文)
    paper_cache: Arc<RwLock<HashMap<u16, HashMap<String, Paper>>>>,
}

impl CrossrefScraper {
    pub fn new(conf_id: &str, conf_name: &str, issn: &str, year_start: u16, year_end: u16) -> Self {
        let http = build_client();
        Self {
            conf_id: conf_id.to_string(),
            conf_name: conf_name.to_string(),
            issns: vec![issn.to_string()],
            year_range: (year_start, year_end),
            interval: DEFAULT_INTERVAL,
            http,
            paper_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// 引く ISSN を足す（印刷版と電子版の両方を持つ誌向け）．
    /// Crossref は ISSN ごとに引くので，両方で引いて DOI で重複を除く．
    /// 既に持っている ISSN は重ねない．
    pub fn with_additional_issns(mut self, issns: &[&str]) -> Self {
        for issn in issns {
            if !self.issns.iter().any(|i| i == issn) {
                self.issns.push(issn.to_string());
            }
        }
        self
    }

    /// 引く ISSN の一覧
    #[cfg(test)]
    pub fn issns(&self) -> &[String] {
        &self.issns
    }

    /// 指定年の論文がキャッシュになければ Crossref から取得してキャッシュに保存．
    ///
    /// 年は `published`（無ければ `published-print`，`published-online`）から取り，
    /// 問い合わせた年と違う論文はその年の一覧に入れない（別の年の問い合わせで拾う．
    /// 印刷版と電子版で年をまたぐ論文が 2 つの年に重複して入らないようにするため）．
    /// 日付をまったく持たない論文は，問い合わせた年に入れる．
    async fn ensure_year_cached(&self, year: u16) -> Result<()> {
        if self.paper_cache.read().await.contains_key(&year) {
            return Ok(());
        }

        let papers =
            api::fetch_papers_for_year(&self.http, &self.issns, &self.conf_id, year, self.interval)
                .await?;

        let mut by_id: HashMap<String, Paper> = HashMap::new();
        for mut paper in papers {
            if paper.year == 0 {
                paper.year = year;
            }
            if paper.year != year {
                tracing::debug!(
                    "[{}] '{}' is dated {}, not {}; left to that year",
                    self.conf_id,
                    paper.title,
                    paper.year,
                    year
                );
                continue;
            }
            by_id.insert(paper.id.clone(), paper);
        }

        self.paper_cache.write().await.insert(year, by_id);
        Ok(())
    }
}

#[async_trait]
impl ConferenceScraper for CrossrefScraper {
    fn id(&self) -> &str {
        &self.conf_id
    }

    fn name(&self) -> &str {
        &self.conf_name
    }

    fn backend_id(&self) -> &str {
        "crossref"
    }

    async fn fetch_years(&self, _client: &reqwest::Client) -> Result<Vec<u16>> {
        Ok((self.year_range.0..=self.year_range.1).collect())
    }

    async fn fetch_paper_list(
        &self,
        _client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        self.ensure_year_cached(year).await?;
        let cache = self.paper_cache.read().await;
        let entries: Vec<PaperListEntry> = cache
            .get(&year)
            .map(|papers| {
                papers
                    .values()
                    .map(|p| PaperListEntry {
                        title: p.title.clone(),
                        authors: p.authors.clone(),
                        detail_url: p.url.clone(),
                        track: None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(entries)
    }

    async fn fetch_paper_detail(
        &self,
        _client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        let id = compute_id(&entry.title);
        let cache = self.paper_cache.read().await;
        // 同じ題が別の年にもある（«Editorial» など）ので，URL（DOI）も合うものを優先する
        let mut by_id = cache.values().filter_map(|papers| papers.get(&id));
        let found = by_id
            .clone()
            .find(|p| p.url == entry.detail_url)
            .or_else(|| by_id.next());
        match found {
            Some(p) => Ok(p.clone()),
            None => bail!(
                "Paper not found in cache: '{}'. Was fetch_paper_list called first?",
                entry.title
            ),
        }
    }

    fn details_are_local(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper(title: &str, year: u16, url: &str) -> Paper {
        Paper {
            id: compute_id(title),
            conference: "jms".to_string(),
            year,
            title: title.to_string(),
            authors: vec![],
            r#abstract: String::new(),
            url: url.to_string(),
            pdf_url: None,
            categories: vec![],
            hash: String::new(),
        }
    }

    #[test]
    fn scraper_id_name_and_backend() {
        let s = CrossrefScraper::new("jms", "J. Math. Sociol.", "0022-250X", 1971, 2025);
        assert_eq!(s.id(), "jms");
        assert_eq!(s.name(), "J. Math. Sociol.");
        assert_eq!(s.backend_id(), "crossref");
        assert!(s.details_are_local());
    }

    #[test]
    fn additional_issns_are_appended_without_duplicates() {
        let s = CrossrefScraper::new("mnsc", "Management Science", "0025-1909", 1954, 2025)
            .with_additional_issns(&["1526-5501", "0025-1909"]);
        assert_eq!(s.issns(), ["0025-1909", "1526-5501"]);
    }

    #[tokio::test]
    async fn fetch_years_range() {
        let s = CrossrefScraper::new("jms", "J. Math. Sociol.", "0022-250X", 1971, 2025);
        let years = s.fetch_years(&reqwest::Client::new()).await.unwrap();
        assert_eq!(years.first().copied(), Some(1971));
        assert_eq!(years.last().copied(), Some(2025));
    }

    #[tokio::test]
    async fn list_and_detail_come_from_the_year_cache() {
        let s = CrossrefScraper::new("jms", "J. Math. Sociol.", "0022-250X", 2020, 2025);
        {
            let mut cache = s.paper_cache.write().await;
            let mut y2024 = HashMap::new();
            let p = paper("Editorial", 2024, "https://doi.org/10.1/e2024");
            y2024.insert(p.id.clone(), p);
            let p = paper("Paper 2024", 2024, "https://doi.org/10.1/p2024");
            y2024.insert(p.id.clone(), p);
            cache.insert(2024, y2024);
            let mut y2023 = HashMap::new();
            let p = paper("Editorial", 2023, "https://doi.org/10.1/e2023");
            y2023.insert(p.id.clone(), p);
            cache.insert(2023, y2023);
        }
        let client = reqwest::Client::new();
        let mut entries = s.fetch_paper_list(&client, 2024).await.unwrap();
        entries.sort_by(|a, b| a.title.cmp(&b.title));
        let titles: Vec<&str> = entries.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, vec!["Editorial", "Paper 2024"]);

        // 同じ題の 2023 年の論文ではなく，URL の合う 2024 年の論文を返す
        let got = s.fetch_paper_detail(&client, &entries[0]).await.unwrap();
        assert_eq!(got.year, 2024);
        assert_eq!(got.url, "https://doi.org/10.1/e2024");
    }

    #[tokio::test]
    async fn detail_cache_miss_is_an_error() {
        let s = CrossrefScraper::new("jms", "J. Math. Sociol.", "0022-250X", 1971, 2025);
        let entry = PaperListEntry {
            title: "Nonexistent".to_string(),
            authors: vec![],
            detail_url: String::new(),
            track: None,
        };
        assert!(
            s.fetch_paper_detail(&reqwest::Client::new(), &entry)
                .await
                .is_err()
        );
    }
}
