//! 会議の公式サイト (neurips.cc・iclr.cc・icml.cc) が公開する一覧 JSON から論文を取る．
//!
//! これらのサイトは MiniConf を使い，`/static/virtual/data/{会議}-{年}-orals-posters.json` に
//! 採択論文 (ポスターと口頭発表) の一覧を置いている．NeurIPS の予稿集サイトに本会議の回が
//! まだ載っていない年や，OpenReview がボット確認で匿名の取得を断る年の代わりに使う．
//! 要約が入っていない回は，必要に応じて会議サイトの論文頁から補う．

use anyhow::{Context, Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::RwLock;

use crate::scraper::{RetryPolicy, fetch_with_policy_optional_404};
use crate::types::{Paper, PaperListEntry, compute_id};

/// 一覧 JSON の URL．`host` は `https://neurips.cc` のような会議サイト，`short` は `neurips` のような接頭辞．
pub fn data_url(host: &str, short: &str, year: u16) -> String {
    format!("{host}/static/virtual/data/{short}-{year}-orals-posters.json")
}

fn compute_hash(title: &str, abstract_text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("{}{}", title, abstract_text).as_bytes());
    format!("{:x}", hasher.finalize())
}

/// 一覧 JSON の 1 件．`site_url` は会議サイトの論文の頁 (要約が一覧に無いときにここから取る)
#[derive(Debug, Clone)]
pub struct MiniconfPaper {
    pub paper: Paper,
    pub site_url: String,
}

/// 一覧 JSON から作った年ごとの論文キャッシュ．
#[derive(Default)]
pub struct MiniconfState {
    papers: RwLock<HashMap<String, Paper>>,
    site_urls: RwLock<HashMap<String, String>>,
    fetches_site_abstracts: AtomicBool,
}

impl MiniconfState {
    /// 前の年の状態を捨てる．
    pub async fn clear(&self) {
        self.fetches_site_abstracts.store(false, Ordering::SeqCst);
        self.papers.write().await.clear();
        self.site_urls.write().await.clear();
    }

    /// 現在の年の一覧でキャッシュを置き換え，同期用の一覧を返す．
    pub async fn replace(&self, entries: Vec<MiniconfPaper>) -> Vec<PaperListEntry> {
        self.clear().await;
        let mut papers = self.papers.write().await;
        let mut site_urls = self.site_urls.write().await;
        let mut list = Vec::with_capacity(entries.len());
        let mut fetches_site_abstracts = false;

        for entry in entries {
            let paper = entry.paper;
            if paper.r#abstract.is_empty() {
                fetches_site_abstracts = true;
                if !entry.site_url.is_empty() {
                    site_urls.insert(paper.id.clone(), entry.site_url);
                }
            }
            list.push(PaperListEntry {
                title: paper.title.clone(),
                authors: paper.authors.clone(),
                detail_url: paper.url.clone(),
                track: paper.categories.first().cloned(),
            });
            papers.insert(paper.id.clone(), paper);
        }
        self.fetches_site_abstracts
            .store(fetches_site_abstracts, Ordering::SeqCst);
        list
    }

    /// キャッシュした論文を返し，要旨が一覧に無ければ会議サイトの頁から補う．
    pub async fn fetch_paper_detail(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
        interval: Duration,
        conference_name: &str,
    ) -> Result<Paper> {
        self.fetch_paper_detail_with_policy(
            client,
            entry,
            interval,
            conference_name,
            &RetryPolicy::standard(3),
        )
        .await
    }

    async fn fetch_paper_detail_with_policy(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
        interval: Duration,
        conference_name: &str,
        policy: &RetryPolicy,
    ) -> Result<Paper> {
        let id = compute_id(&entry.title);
        let paper = match self.papers.read().await.get(&id) {
            Some(paper) => paper.clone(),
            None => bail!(
                "Paper not found in MiniConf cache: '{}'. Was fetch_paper_list called first?",
                entry.title
            ),
        };
        if !paper.r#abstract.is_empty() {
            return Ok(paper);
        }

        let site_url = self.site_urls.read().await.get(&id).cloned();
        let Some(site_url) = site_url else {
            tracing::warn!(
                "{conference_name}: no paper page for '{}'; keeping an empty abstract",
                paper.title
            );
            return Ok(paper);
        };
        match fetch_site_abstract_optional_with_policy(client, &site_url, interval, policy).await? {
            Some(abstract_text) => Ok(with_abstract(paper, abstract_text)),
            None => {
                tracing::warn!(
                    "{conference_name}: no abstract on {site_url}; keeping an empty abstract"
                );
                Ok(paper)
            }
        }
    }

    /// 詳細の取得がすべてキャッシュ内で完結するか．
    pub fn details_are_local(&self) -> bool {
        !self.fetches_site_abstracts.load(Ordering::SeqCst)
    }
}

/// 一覧 JSON を取得する．404 または論文 0 件は，まだ未公開として `None` を返す．
pub async fn fetch_entries_optional(
    client: &reqwest::Client,
    host: &str,
    short: &str,
    year: u16,
    conf_id: &str,
    interval: Duration,
) -> Result<Option<Vec<MiniconfPaper>>> {
    fetch_entries_optional_with_policy(
        client,
        host,
        short,
        year,
        conf_id,
        interval,
        &RetryPolicy::standard(3),
    )
    .await
}

async fn fetch_entries_optional_with_policy(
    client: &reqwest::Client,
    host: &str,
    short: &str,
    year: u16,
    conf_id: &str,
    interval: Duration,
    policy: &RetryPolicy,
) -> Result<Option<Vec<MiniconfPaper>>> {
    let url = data_url(host, short, year);
    let Some(body) = fetch_with_policy_optional_404(client, &url, interval, policy)
        .await
        .with_context(|| format!("failed to fetch MiniConf data: {url}"))?
    else {
        return Ok(None);
    };
    optional_entries_from_body(&body, host, conf_id, year, &url)
}

fn optional_entries_from_body(
    body: &str,
    host: &str,
    conf_id: &str,
    year: u16,
    url: &str,
) -> Result<Option<Vec<MiniconfPaper>>> {
    let entries = parse_entries(body, host, conf_id, year)?;
    if entries.is_empty() {
        return Ok(None);
    }
    let without_abstract = entries
        .iter()
        .filter(|entry| entry.paper.r#abstract.is_empty())
        .count();
    tracing::info!(
        "{conf_id} {year}: {} papers from {url} ({without_abstract} without abstract)",
        entries.len()
    );
    Ok(Some(entries))
}

/// 会議サイトの論文頁から要旨を取る．404 と要旨の無い頁は `None`，それ以外の取得失敗は `Err`．
async fn fetch_site_abstract_optional_with_policy(
    client: &reqwest::Client,
    site_url: &str,
    interval: Duration,
    policy: &RetryPolicy,
) -> Result<Option<String>> {
    let Some(html) = fetch_with_policy_optional_404(client, site_url, interval, policy).await?
    else {
        return Ok(None);
    };
    Ok(parse_site_abstract(&html))
}

/// 論文の頁の要約 (MiniConf の `abstract-text-inner`．古い頁は `#abstract`)
pub fn parse_site_abstract(html: &str) -> Option<String> {
    let doc = scraper::Html::parse_document(html);
    for sel in [
        ".abstract-text-inner",
        "#abstractText",
        "#abstract",
        "div.abstract",
    ] {
        let selector = scraper::Selector::parse(sel).ok()?;
        if let Some(el) = doc.select(&selector).next() {
            let text = el.text().collect::<Vec<_>>().join(" ");
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let text = text.trim_start_matches("Abstract").trim().to_string();
            if text.len() > 50 {
                return Some(text);
            }
        }
    }
    None
}

/// 一覧 JSON を論文にする．同じ題名 (口頭発表とポスターの重複) は 1 件にまとめる．
/// 本体は `parse_entries` を使うので，テストからだけ呼ばれる．
#[cfg(test)]
pub fn parse_papers(body: &str, host: &str, conf_id: &str, year: u16) -> Result<Vec<Paper>> {
    Ok(parse_entries(body, host, conf_id, year)?
        .into_iter()
        .map(|e| e.paper)
        .collect())
}

/// 一覧 JSON を論文と会議サイトの頁の組にする．
pub fn parse_entries(
    body: &str,
    host: &str,
    conf_id: &str,
    year: u16,
) -> Result<Vec<MiniconfPaper>> {
    let root: Value = serde_json::from_str(body).context("MiniConf data is not JSON")?;
    let items = root
        .get("results")
        .and_then(Value::as_array)
        .or_else(|| root.as_array())
        .context("MiniConf data has no `results` array")?;

    let oral_count = items
        .iter()
        .filter(|item| text(item, "eventtype") == "Oral")
        .count();
    let poster_with_oral_decision_count = items
        .iter()
        .filter(|item| {
            text(item, "eventtype") == "Poster"
                && text(item, "decision").to_ascii_lowercase().contains("oral")
        })
        .count();
    let drop_oral_entries = poster_with_oral_decision_count >= oral_count;

    let mut seen = HashSet::new();
    let mut papers = Vec::new();
    for item in items {
        let title = text(item, "name");
        if title.is_empty() {
            continue;
        }
        // 一覧にはポスターと口頭発表のほか，基調講演などが混じることがある
        let event = text(item, "eventtype");
        if !event.is_empty() && event != "Poster" && event != "Oral" {
            continue;
        }
        if drop_oral_entries && event == "Oral" {
            continue;
        }
        let id = compute_id(&title);
        if !seen.insert(id.clone()) {
            continue;
        }
        let abstract_text = text(item, "abstract");
        let authors = item
            .get("authors")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|a| a.get("fullname").and_then(Value::as_str))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let site_url = {
            let path = text(item, "virtualsite_url");
            if path.is_empty() || path.starts_with("http") {
                path
            } else {
                format!("{host}{path}")
            }
        };
        let url = non_empty(text(item, "paper_url")).unwrap_or_else(|| site_url.clone());
        let pdf_url = non_empty(text(item, "paper_pdf_url"));
        let track = track_of(&text(item, "sourceurl"));
        let decision = text(item, "decision");
        let categories = [track, non_empty(decision)].into_iter().flatten().collect();
        papers.push(MiniconfPaper {
            paper: Paper {
                id,
                conference: conf_id.to_string(),
                year,
                hash: compute_hash(&title, &abstract_text),
                title,
                authors,
                r#abstract: abstract_text,
                url,
                pdf_url,
                categories,
            },
            site_url,
        });
    }
    Ok(papers)
}

/// 要約を付け替えた論文 (ハッシュも作り直す)
pub fn with_abstract(mut paper: Paper, abstract_text: String) -> Paper {
    paper.hash = compute_hash(&paper.title, &abstract_text);
    paper.r#abstract = abstract_text;
    paper
}

fn text(item: &Value, key: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

fn non_empty(s: String) -> Option<String> {
    if s.trim().is_empty() { None } else { Some(s) }
}

/// `https://openreview.net/group?id=NeurIPS.cc/2025/Datasets_and_Benchmarks_Track` → `Datasets_and_Benchmarks_Track`
fn track_of(source_url: &str) -> Option<String> {
    let last = source_url.rsplit('/').next()?.trim();
    if last.is_empty() || last.contains('=') {
        None
    } else {
        Some(last.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SAMPLE: &str = r#"{"count": 4, "results": [
        {"id": 1, "name": "A  Paper", "abstract": "Some  abstract.", "authors": [{"fullname": "Ann Lee"}, {"fullname": "Bo Chen"}],
         "eventtype": "Poster", "decision": "Accept (Poster)", "sourceurl": "https://openreview.net/group?id=NeurIPS.cc/2025/Conference",
         "paper_url": "https://openreview.net/forum?id=abc", "paper_pdf_url": "https://openreview.net/pdf?id=abc", "virtualsite_url": "/virtual/2025/poster/1"},
        {"id": 2, "name": "A Paper", "eventtype": "Oral", "authors": []},
        {"id": 3, "name": "Keynote", "eventtype": "Invited Talk", "authors": []},
        {"id": 4, "name": "No Abstract Paper", "authors": [{"fullname": "Cy"}], "eventtype": "Poster",
         "sourceurl": "https://openreview.net/group?id=ICLR.cc/2026/Conference", "virtualsite_url": "/virtual/2026/poster/4"}
    ]}"#;

    #[test]
    fn parses_and_deduplicates() {
        let papers = parse_papers(SAMPLE, "https://neurips.cc", "neurips", 2025).unwrap();
        assert_eq!(papers.len(), 2);
        let p = &papers[0];
        assert_eq!(p.title, "A Paper");
        assert_eq!(p.r#abstract, "Some abstract.");
        assert_eq!(p.authors, vec!["Ann Lee", "Bo Chen"]);
        assert_eq!(p.url, "https://openreview.net/forum?id=abc");
        assert_eq!(
            p.pdf_url.as_deref(),
            Some("https://openreview.net/pdf?id=abc")
        );
        assert_eq!(p.categories, vec!["Conference", "Accept (Poster)"]);
        assert_eq!(p.id, compute_id("A Paper"));
    }

    #[test]
    fn keeps_papers_without_abstract_and_builds_site_url() {
        let papers = parse_papers(SAMPLE, "https://iclr.cc", "iclr", 2026).unwrap();
        let p = papers
            .iter()
            .find(|p| p.title == "No Abstract Paper")
            .unwrap();
        assert!(p.r#abstract.is_empty());
        assert_eq!(p.url, "https://iclr.cc/virtual/2026/poster/4");
        assert_eq!(p.pdf_url, None);
    }

    #[test]
    fn keeps_site_url() {
        let entries = parse_entries(SAMPLE, "https://iclr.cc", "iclr", 2026).unwrap();
        let e = entries
            .iter()
            .find(|e| e.paper.title == "No Abstract Paper")
            .unwrap();
        assert_eq!(e.site_url, "https://iclr.cc/virtual/2026/poster/4");
    }

    #[test]
    fn drops_oral_entries_when_posters_cover_all_oral_decisions() {
        let body = r#"{"results": [
            {"name": "AlphaEdit: Null-Space Constrained Knowledge Editing",
             "eventtype": "Poster", "decision": "Accept (oRaL)",
             "paper_url": "https://openreview.net/forum?id=real-paper"},
            {"name": "AlphaEdit: Null-Space Constrained Model Editing",
             "eventtype": "Oral",
             "paper_url": "https://openreview.net/forum?id=2025-Oral--3792-1b8c5011"}
        ]}"#;

        let papers = parse_papers(body, "https://iclr.cc", "iclr", 2025).unwrap();

        assert_eq!(papers.len(), 1);
        assert_eq!(
            papers[0].title,
            "AlphaEdit: Null-Space Constrained Knowledge Editing"
        );
        assert_eq!(papers[0].url, "https://openreview.net/forum?id=real-paper");
    }

    #[test]
    fn keeps_oral_entries_when_posters_do_not_cover_all_orals() {
        let body = r#"{"results": [
            {"name": "Poster also accepted as oral", "eventtype": "Poster",
             "decision": "Accept (Oral)"},
            {"name": "First distinct oral", "eventtype": "Oral"},
            {"name": "Second distinct oral", "eventtype": "Oral"}
        ]}"#;

        let papers = parse_papers(body, "https://iclr.cc", "iclr", 2025).unwrap();

        assert_eq!(papers.len(), 3);
        assert!(
            papers
                .iter()
                .any(|paper| paper.title == "First distinct oral")
        );
        assert!(
            papers
                .iter()
                .any(|paper| paper.title == "Second distinct oral")
        );
    }

    #[test]
    fn parses_site_abstract() {
        let html = r#"<div class="abstract-section"><h3 class="abstract-header">Abstract</h3>
            <div class="abstract-content"><div class="abstract-text collapsed" id="abstractText">
            <div class="abstract-text-inner"><p>Reinforcement learning from human feedback (RLHF) with proximal policy
            optimization is widely used but often yields less diverse outputs.</p></div></div></div></div>"#;
        let text = parse_site_abstract(html).unwrap();
        assert!(text.starts_with(
            "Reinforcement learning from human feedback (RLHF) with proximal policy optimization"
        ));
        assert!(parse_site_abstract("<html><body>nothing</body></html>").is_none());
    }

    #[test]
    fn rejects_non_json() {
        assert!(parse_papers("<html>", "https://iclr.cc", "iclr", 2026).is_err());
    }

    #[test]
    fn data_url_format() {
        assert_eq!(
            data_url("https://neurips.cc", "neurips", 2025),
            "https://neurips.cc/static/virtual/data/neurips-2025-orals-posters.json"
        );
    }

    fn fast_policy() -> RetryPolicy {
        RetryPolicy {
            max_retries: 1,
            throttle_retries: 1,
            backoff_base: Duration::from_millis(1),
            throttle_base: Duration::from_millis(1),
            max_wait: Duration::from_millis(1),
        }
    }

    #[tokio::test]
    async fn optional_entries_treat_404_and_zero_papers_as_unpublished() {
        let server = MockServer::start().await;
        let json_path = "/static/virtual/data/neurips-2027-orals-posters.json";
        Mock::given(method("GET"))
            .and(path(json_path))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let client = reqwest::Client::new();
        let entries = fetch_entries_optional(
            &client,
            &server.uri(),
            "neurips",
            2027,
            "neurips",
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert!(entries.is_none());

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(json_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results": []}"#))
            .mount(&server)
            .await;
        let entries = fetch_entries_optional(
            &client,
            &server.uri(),
            "neurips",
            2027,
            "neurips",
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert!(entries.is_none());
    }

    #[tokio::test]
    async fn optional_entries_propagate_http_500() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2027-orals-posters.json"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let result = fetch_entries_optional_with_policy(
            &reqwest::Client::new(),
            &server.uri(),
            "neurips",
            2027,
            "neurips",
            Duration::ZERO,
            &fast_policy(),
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn optional_site_abstract_distinguishes_missing_from_failure() {
        let server = MockServer::start().await;
        let page_path = "/virtual/2026/poster/123";
        let page_url = format!("{}{page_path}", server.uri());
        let client = reqwest::Client::new();

        Mock::given(method("GET"))
            .and(path(page_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<div class="abstract-text-inner">This abstract is deliberately longer than fifty characters so the parser accepts it.</div>"#,
            ))
            .mount(&server)
            .await;
        let abstract_text = fetch_site_abstract_optional_with_policy(
            &client,
            &page_url,
            Duration::ZERO,
            &fast_policy(),
        )
        .await
        .unwrap();
        assert_eq!(
            abstract_text.as_deref(),
            Some(
                "This abstract is deliberately longer than fifty characters so the parser accepts it."
            )
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(page_path))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        assert!(
            fetch_site_abstract_optional_with_policy(
                &client,
                &page_url,
                Duration::ZERO,
                &fast_policy(),
            )
            .await
            .unwrap()
            .is_none()
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(page_path))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>No abstract</html>"))
            .mount(&server)
            .await;
        assert!(
            fetch_site_abstract_optional_with_policy(
                &client,
                &page_url,
                Duration::ZERO,
                &fast_policy(),
            )
            .await
            .unwrap()
            .is_none()
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(page_path))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let result = fetch_site_abstract_optional_with_policy(
            &client,
            &page_url,
            Duration::ZERO,
            &fast_policy(),
        )
        .await;
        assert!(result.is_err());
    }

    fn miniconf_entry(title: &str, abstract_text: &str, site_url: String) -> MiniconfPaper {
        MiniconfPaper {
            paper: Paper {
                id: compute_id(title),
                conference: "neurips".to_string(),
                year: 2026,
                hash: "initial".to_string(),
                title: title.to_string(),
                authors: vec!["Ada".to_string()],
                r#abstract: abstract_text.to_string(),
                url: site_url.clone(),
                pdf_url: None,
                categories: vec!["Conference".to_string()],
            },
            site_url,
        }
    }

    #[tokio::test]
    async fn state_fetches_missing_abstract_and_resets_between_years() {
        let server = MockServer::start().await;
        let site_path = "/virtual/2026/poster/1";
        let site_url = format!("{}{site_path}", server.uri());
        Mock::given(method("GET"))
            .and(path(site_path))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<div class="abstract-text-inner">A sufficiently long abstract fetched from the conference paper page for this test.</div>"#,
            ))
            .mount(&server)
            .await;

        let state = MiniconfState::default();
        let list = state
            .replace(vec![miniconf_entry("Missing Abstract", "", site_url)])
            .await;
        assert!(!state.details_are_local());
        let paper = state
            .fetch_paper_detail(&reqwest::Client::new(), &list[0], Duration::ZERO, "NeurIPS")
            .await
            .unwrap();
        assert!(paper.r#abstract.starts_with("A sufficiently long abstract"));

        state
            .replace(vec![miniconf_entry(
                "Local Abstract",
                "Already present in the JSON",
                String::new(),
            )])
            .await;
        assert!(state.details_are_local());
        assert!(
            state
                .fetch_paper_detail(&reqwest::Client::new(), &list[0], Duration::ZERO, "NeurIPS",)
                .await
                .is_err(),
            "the previous year's cache must be cleared"
        );
    }

    #[tokio::test]
    async fn state_keeps_empty_abstract_for_404_and_propagates_500() {
        let server = MockServer::start().await;
        let site_path = "/virtual/2026/poster/404";
        let site_url = format!("{}{site_path}", server.uri());
        Mock::given(method("GET"))
            .and(path(site_path))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let state = MiniconfState::default();
        let list = state
            .replace(vec![miniconf_entry("Missing Page", "", site_url)])
            .await;
        let paper = state
            .fetch_paper_detail(&reqwest::Client::new(), &list[0], Duration::ZERO, "NeurIPS")
            .await
            .unwrap();
        assert!(paper.r#abstract.is_empty());

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(site_path))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let result = state
            .fetch_paper_detail_with_policy(
                &reqwest::Client::new(),
                &list[0],
                Duration::ZERO,
                "NeurIPS",
                &fast_policy(),
            )
            .await;
        assert!(result.is_err());
    }
}
