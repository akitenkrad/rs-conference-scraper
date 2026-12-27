pub mod api;
pub mod auth;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::scraper::miniconf::MiniconfState;
use crate::types::{Paper, PaperListEntry, compute_id};

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);

/// OpenReview が使えないときに使う，公式サイトの一覧 JSON (MiniConf)
const MINICONF_HOST: &str = "https://iclr.cc";

pub struct IclrScraper {
    interval: Duration,
    session: Arc<auth::Session>,
    miniconf_host: String,
    paper_cache: Arc<RwLock<HashMap<String, Paper>>>,
    miniconf: MiniconfState,
    using_miniconf: AtomicBool,
}

impl IclrScraper {
    pub fn new() -> Self {
        Self {
            interval: DEFAULT_INTERVAL,
            session: Arc::new(auth::Session::from_env()),
            miniconf_host: MINICONF_HOST.to_string(),
            paper_cache: Arc::new(RwLock::new(HashMap::new())),
            miniconf: MiniconfState::default(),
            using_miniconf: AtomicBool::new(false),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    async fn fetch_miniconf_after_openreview_error(
        &self,
        client: &reqwest::Client,
        year: u16,
        openreview_error: anyhow::Error,
    ) -> Result<Vec<PaperListEntry>> {
        self.using_miniconf.store(false, Ordering::SeqCst);
        self.paper_cache.write().await.clear();
        self.miniconf.clear().await;
        let entries = crate::scraper::miniconf::fetch_entries_optional(
            client,
            &self.miniconf_host,
            "iclr",
            year,
            self.id(),
            self.interval,
        )
        .await
        .with_context(|| format!("ICLR {year}: OpenReview failed: {openreview_error:#}"))?;

        let Some(entries) = entries else {
            if year >= crate::conference::current_year() {
                return Ok(Vec::new());
            }
            return Err(openreview_error.context(format!(
                "ICLR {year}: MiniConf data is not published at {}",
                self.miniconf_host
            )));
        };

        let entries = self.miniconf.replace(entries).await;
        self.using_miniconf.store(true, Ordering::SeqCst);
        Ok(entries)
    }
}

#[async_trait]
impl ConferenceScraper for IclrScraper {
    fn id(&self) -> &str {
        "iclr"
    }

    fn name(&self) -> &str {
        "ICLR"
    }

    fn backend_id(&self) -> &str {
        "openreview"
    }

    async fn fetch_years(&self, _client: &reqwest::Client) -> Result<Vec<u16>> {
        Ok((2018..=crate::conference::current_year()).collect())
    }

    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        self.using_miniconf.store(false, Ordering::SeqCst);
        self.paper_cache.write().await.clear();
        self.miniconf.clear().await;
        let papers =
            match api::fetch_papers_for_year(client, &self.session, year, self.interval).await {
                Ok(papers) => papers,
                Err(err) => {
                    // OpenReview がボット確認で匿名の取得を断る年 (2026 など) は，公式サイトの一覧 JSON を使う．
                    // 一覧 JSON に要約が無いときは，詳細の取得で会議サイトの論文の頁から取る．
                    tracing::warn!(
                        "ICLR {year}: OpenReview failed ({err:#}); trying {}",
                        self.miniconf_host
                    );
                    return self
                        .fetch_miniconf_after_openreview_error(client, year, err)
                        .await;
                }
            };

        let mut entries = Vec::with_capacity(papers.len());
        let mut cache = self.paper_cache.write().await;

        for paper in papers {
            entries.push(PaperListEntry {
                title: paper.title.clone(),
                authors: paper.authors.clone(),
                detail_url: paper.url.clone(),
                track: paper.categories.first().cloned(),
            });
            cache.insert(paper.id.clone(), paper);
        }

        Ok(entries)
    }

    async fn fetch_paper_detail(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        if self.using_miniconf.load(Ordering::SeqCst) {
            return self
                .miniconf
                .fetch_paper_detail(client, entry, self.interval, self.name())
                .await;
        }
        let id = compute_id(&entry.title);
        match self.paper_cache.read().await.get(&id) {
            Some(paper) => Ok(paper.clone()),
            None => bail!(
                "Paper not found in cache: '{}'. Was fetch_paper_list called first?",
                entry.title
            ),
        }
    }

    /// OpenReview から取った年は，詳細を一覧の取得時に作ったキャッシュから返すので通信しない．
    /// 会議サイトの一覧 JSON に要約が無かった年は，論文の頁を取りに行く．
    fn details_are_local(&self) -> bool {
        !self.using_miniconf.load(Ordering::SeqCst) || self.miniconf.details_are_local()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn test_scraper(server: &MockServer) -> IclrScraper {
        let mut scraper = IclrScraper::new().with_interval(Duration::ZERO);
        scraper.miniconf_host = server.uri();
        scraper
    }

    fn openreview_error() -> anyhow::Error {
        anyhow::anyhow!("OpenReview test failure")
    }

    #[test]
    fn test_scraper_id_and_name() {
        let scraper = IclrScraper::new();
        assert_eq!(scraper.id(), "iclr");
        assert_eq!(scraper.name(), "ICLR");
    }

    #[tokio::test]
    async fn test_fetch_years() {
        let scraper = IclrScraper::new();
        let client = reqwest::Client::new();
        let years = scraper.fetch_years(&client).await.unwrap();
        assert_eq!(years.first(), Some(&2018));
        assert_eq!(years.last(), Some(&crate::conference::current_year()));
        assert!(years.contains(&2026));
    }

    #[tokio::test]
    async fn test_paper_cache_roundtrip() {
        let scraper = IclrScraper::new();

        let paper = Paper {
            id: compute_id("Test ICLR Paper"),
            conference: "iclr".to_string(),
            year: 2024,
            title: "Test ICLR Paper".to_string(),
            authors: vec!["Alice".to_string(), "Bob".to_string()],
            r#abstract: "An abstract.".to_string(),
            url: "https://openreview.net/forum?id=test123".to_string(),
            pdf_url: Some("https://openreview.net/pdf/test123.pdf".to_string()),
            categories: vec!["poster".to_string()],
            hash: "somehash".to_string(),
        };

        {
            let mut cache = scraper.paper_cache.write().await;
            cache.insert(paper.id.clone(), paper.clone());
        }

        let entry = PaperListEntry {
            title: "Test ICLR Paper".to_string(),
            authors: vec!["Alice".to_string(), "Bob".to_string()],
            detail_url: "https://openreview.net/forum?id=test123".to_string(),
            track: Some("poster".to_string()),
        };

        let client = reqwest::Client::new();
        let result = scraper.fetch_paper_detail(&client, &entry).await.unwrap();
        assert_eq!(result.title, "Test ICLR Paper");
        assert_eq!(result.id, compute_id("Test ICLR Paper"));
    }

    #[tokio::test]
    async fn test_paper_cache_miss() {
        let scraper = IclrScraper::new();
        let entry = PaperListEntry {
            title: "Nonexistent".to_string(),
            authors: vec![],
            detail_url: "https://example.com".to_string(),
            track: None,
        };

        let client = reqwest::Client::new();
        let result = scraper.fetch_paper_detail(&client, &entry).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn empty_miniconf_data_is_unpublished_for_current_year() {
        let server = MockServer::start().await;
        let year = crate::conference::current_year();
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/iclr-{year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results": []}"#))
            .mount(&server)
            .await;

        let entries = test_scraper(&server)
            .fetch_miniconf_after_openreview_error(
                &reqwest::Client::new(),
                year,
                openreview_error(),
            )
            .await
            .unwrap();
        assert!(entries.is_empty());
    }

    #[tokio::test]
    async fn empty_miniconf_data_is_an_error_for_past_year() {
        let server = MockServer::start().await;
        let year = crate::conference::current_year() - 1;
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/iclr-{year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results": []}"#))
            .mount(&server)
            .await;

        let error = test_scraper(&server)
            .fetch_miniconf_after_openreview_error(
                &reqwest::Client::new(),
                year,
                openreview_error(),
            )
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("OpenReview test failure"), "{message}");
    }

    #[tokio::test]
    async fn miniconf_5xx_preserves_the_openreview_error() {
        let server = MockServer::start().await;
        let year = crate::conference::current_year();
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/iclr-{year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
            .mount(&server)
            .await;

        let error = test_scraper(&server)
            .fetch_miniconf_after_openreview_error(
                &reqwest::Client::new(),
                year,
                openreview_error(),
            )
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("OpenReview test failure"), "{message}");
        assert!(message.contains("503"), "{message}");
    }

    #[tokio::test]
    async fn valid_miniconf_data_returns_papers() {
        let server = MockServer::start().await;
        let year = crate::conference::current_year();
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/iclr-{year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"results":[{{"name":"Fallback ICLR Paper","abstract":"Abstract from MiniConf","authors":[{{"fullname":"Ada Lovelace"}}],"eventtype":"Poster","virtualsite_url":"/virtual/{year}/poster/1"}}]}}"#
            )))
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let entries = scraper
            .fetch_miniconf_after_openreview_error(
                &reqwest::Client::new(),
                year,
                openreview_error(),
            )
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "Fallback ICLR Paper");
        assert!(scraper.details_are_local());
        let paper = scraper
            .fetch_paper_detail(&reqwest::Client::new(), &entries[0])
            .await
            .unwrap();
        assert_eq!(paper.r#abstract, "Abstract from MiniConf");
    }

    #[tokio::test]
    async fn changing_miniconf_year_clears_the_previous_year() {
        let server = MockServer::start().await;
        let first_year = crate::conference::current_year();
        let next_year = first_year + 1;
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/iclr-{first_year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"results":[{{"name":"Previous ICLR Paper","abstract":"Previous abstract","authors":[],"eventtype":"Poster","virtualsite_url":"/virtual/{first_year}/poster/1"}}]}}"#
            )))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/iclr-{next_year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results": []}"#))
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let old_entries = scraper
            .fetch_miniconf_after_openreview_error(
                &reqwest::Client::new(),
                first_year,
                openreview_error(),
            )
            .await
            .unwrap();
        assert_eq!(old_entries.len(), 1);

        let new_entries = scraper
            .fetch_miniconf_after_openreview_error(
                &reqwest::Client::new(),
                next_year,
                openreview_error(),
            )
            .await
            .unwrap();
        assert!(new_entries.is_empty());
        assert!(
            scraper
                .fetch_paper_detail(&reqwest::Client::new(), &old_entries[0])
                .await
                .is_err(),
            "the previous year's MiniConf cache must be cleared"
        );
    }
}
