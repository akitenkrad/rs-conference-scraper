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
use crate::types::{Paper, PaperListEntry, compute_id};

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);

/// OpenReview が使えないときに使う，公式サイトの一覧 JSON (MiniConf)
const MINICONF_HOST: &str = "https://iclr.cc";

pub struct IclrScraper {
    interval: Duration,
    session: Arc<auth::Session>,
    paper_cache: Arc<RwLock<HashMap<String, Paper>>>,
    /// 一覧 JSON で要約が無かった論文の，会議サイトの頁 (題名の ID → URL)
    site_urls: Arc<RwLock<HashMap<String, String>>>,
    /// 現在の年の詳細に，会議サイトの頁を取りに行く論文があるか
    fetches_site_abstracts: Arc<AtomicBool>,
}

impl IclrScraper {
    pub fn new() -> Self {
        Self {
            interval: DEFAULT_INTERVAL,
            session: Arc::new(auth::Session::from_env()),
            paper_cache: Arc::new(RwLock::new(HashMap::new())),
            site_urls: Arc::new(RwLock::new(HashMap::new())),
            fetches_site_abstracts: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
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
        self.fetches_site_abstracts.store(false, Ordering::SeqCst);
        let papers = match api::fetch_papers_for_year(client, &self.session, year, self.interval)
            .await
        {
            Ok(papers) => papers,
            Err(err) => {
                // OpenReview がボット確認で匿名の取得を断る年 (2026 など) は，公式サイトの一覧 JSON を使う．
                // 一覧 JSON に要約が無いときは，詳細の取得で会議サイトの論文の頁から取る．
                tracing::warn!("ICLR {year}: OpenReview failed ({err:#}); trying {MINICONF_HOST}");
                let entries = crate::scraper::miniconf::fetch_entries(
                    client,
                    MINICONF_HOST,
                    "iclr",
                    year,
                    self.id(),
                    self.interval,
                )
                .await
                .with_context(|| format!("ICLR {year}: OpenReview failed: {err:#}"))?;
                let mut site_urls = self.site_urls.write().await;
                let mut papers = Vec::with_capacity(entries.len());
                for e in entries {
                    if e.paper.r#abstract.is_empty() && !e.site_url.is_empty() {
                        site_urls.insert(e.paper.id.clone(), e.site_url);
                    }
                    papers.push(e.paper);
                }
                if !site_urls.is_empty() {
                    self.fetches_site_abstracts.store(true, Ordering::SeqCst);
                }
                papers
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
        let id = compute_id(&entry.title);
        let paper = match self.paper_cache.read().await.get(&id) {
            Some(paper) => paper.clone(),
            None => bail!(
                "Paper not found in cache: '{}'. Was fetch_paper_list called first?",
                entry.title
            ),
        };
        let site_url = self.site_urls.read().await.get(&id).cloned();
        if let Some(site_url) = site_url {
            match crate::scraper::miniconf::fetch_site_abstract(client, &site_url, self.interval)
                .await
            {
                Ok(abs) => return Ok(crate::scraper::miniconf::with_abstract(paper, abs)),
                // 要約が取れなくても論文は残す (enrich で後から補える)
                Err(err) => tracing::warn!("ICLR: {err:#}"),
            }
        }
        Ok(paper)
    }

    /// OpenReview から取った年は，詳細を一覧の取得時に作ったキャッシュから返すので通信しない．
    /// 会議サイトの一覧 JSON に要約が無かった年は，論文の頁を取りに行く．
    fn details_are_local(&self) -> bool {
        !self.fetches_site_abstracts.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
