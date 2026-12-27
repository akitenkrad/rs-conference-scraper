pub mod list;
pub mod years;

use anyhow::Result;
use async_trait::async_trait;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::scraper::dblp::DblpScraper;
use crate::types::{Paper, PaperListEntry, compute_id};

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);

pub struct AamasScraper {
    base_url: String,
    interval: Duration,
    dblp: DblpScraper,
    paper_cache: Arc<RwLock<HashMap<String, Paper>>>,
    paper_years: Arc<RwLock<HashMap<String, u16>>>,
}

#[derive(Debug, PartialEq, Eq)]
enum Backend {
    Dblp,
    Official,
}

fn backend_for_year(year: u16) -> Backend {
    if year >= 2026 {
        Backend::Dblp
    } else {
        Backend::Official
    }
}

fn new_dblp_scraper() -> DblpScraper {
    DblpScraper::new(
        "aamas",
        "AAMAS",
        "ifaamas",
        2026,
        crate::conference::current_year(),
    )
}

impl AamasScraper {
    pub fn new() -> Self {
        Self {
            base_url: "https://www.ifaamas.org".to_string(),
            interval: DEFAULT_INTERVAL,
            dblp: new_dblp_scraper(),
            paper_cache: Arc::new(RwLock::new(HashMap::new())),
            paper_years: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        let dblp = std::mem::replace(&mut self.dblp, new_dblp_scraper());
        self.dblp = dblp.with_interval(interval);
        self
    }

    #[cfg(test)]
    fn with_test_sources(mut self, official_base_url: &str, sparql_endpoint: &str) -> Self {
        self.base_url = official_base_url.to_string();
        let dblp = std::mem::replace(&mut self.dblp, new_dblp_scraper());
        self.dblp = dblp.with_sparql_endpoint(sparql_endpoint);
        self
    }
}

#[async_trait]
impl ConferenceScraper for AamasScraper {
    fn id(&self) -> &str {
        "aamas"
    }

    fn name(&self) -> &str {
        "AAMAS"
    }

    fn backend_id(&self) -> &str {
        "aamas"
    }

    async fn fetch_years(&self, _client: &reqwest::Client) -> Result<Vec<u16>> {
        Ok(years::available_years())
    }

    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        let entries = match backend_for_year(year) {
            Backend::Dblp => self.dblp.fetch_paper_list(client, year).await?,
            Backend::Official => {
                let (entries, papers) =
                    list::fetch_paper_list(client, &self.base_url, year, self.interval).await?;
                let mut cache = self.paper_cache.write().await;
                for paper in papers {
                    cache.insert(paper.id.clone(), paper);
                }
                entries
            }
        };

        let mut paper_years = self.paper_years.write().await;
        for entry in &entries {
            paper_years.insert(compute_id(&entry.title), year);
        }

        Ok(entries)
    }

    async fn fetch_paper_detail(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        let id = compute_id(&entry.title);
        let year = self
            .paper_years
            .read()
            .await
            .get(&id)
            .copied()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Paper not found in cache: '{}'. Was fetch_paper_list called first?",
                    entry.title
                )
            })?;
        match backend_for_year(year) {
            Backend::Dblp => self.dblp.fetch_paper_detail(client, entry).await,
            Backend::Official => {
                let cache = self.paper_cache.read().await;
                cache.get(&id).cloned().ok_or_else(|| {
                    anyhow::anyhow!(
                        "Paper not found in cache: '{}'. Was fetch_paper_list called first?",
                        entry.title
                    )
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scraper_id_and_name() {
        let scraper = AamasScraper::new();
        assert_eq!(scraper.id(), "aamas");
        assert_eq!(scraper.name(), "AAMAS");
    }

    #[tokio::test]
    async fn test_paper_cache_roundtrip() {
        let scraper = AamasScraper::new();

        let paper = Paper {
            id: compute_id("Test AAMAS Paper"),
            conference: "aamas".to_string(),
            year: 2024,
            title: "Test AAMAS Paper".to_string(),
            authors: vec!["Alice Smith".to_string()],
            r#abstract: String::new(),
            url: "https://www.ifaamas.org/Proceedings/aamas2024/pdfs/p4.pdf".to_string(),
            pdf_url: Some("https://www.ifaamas.org/Proceedings/aamas2024/pdfs/p4.pdf".to_string()),
            categories: vec!["Full Research Papers".to_string()],
            hash: "somehash".to_string(),
        };

        {
            let mut cache = scraper.paper_cache.write().await;
            cache.insert(paper.id.clone(), paper.clone());
        }
        scraper
            .paper_years
            .write()
            .await
            .insert(paper.id.clone(), paper.year);

        let entry = PaperListEntry {
            title: "Test AAMAS Paper".to_string(),
            authors: vec!["Alice Smith".to_string()],
            detail_url: "https://www.ifaamas.org/Proceedings/aamas2024/pdfs/p4.pdf".to_string(),
            track: Some("Full Research Papers".to_string()),
        };

        let client = reqwest::Client::new();
        let result = scraper.fetch_paper_detail(&client, &entry).await.unwrap();
        assert_eq!(result.title, "Test AAMAS Paper");
        assert_eq!(result.id, compute_id("Test AAMAS Paper"));
        assert!(result.r#abstract.is_empty());
    }

    #[tokio::test]
    async fn test_paper_cache_miss() {
        let scraper = AamasScraper::new();
        let entry = PaperListEntry {
            title: "Nonexistent Paper".to_string(),
            authors: vec![],
            detail_url: "https://example.com".to_string(),
            track: None,
        };

        let client = reqwest::Client::new();
        let result = scraper.fetch_paper_detail(&client, &entry).await;
        assert!(result.is_err());
    }

    #[test]
    fn backend_switches_to_dblp_in_2026_without_changing_detail_locality() {
        assert_eq!(backend_for_year(2025), Backend::Official);
        assert_eq!(backend_for_year(2026), Backend::Dblp);
        assert_eq!(backend_for_year(2030), Backend::Dblp);
        assert!(!AamasScraper::new().details_are_local());
    }

    #[tokio::test]
    async fn year_2026_uses_ifaamas_stream_and_2025_uses_official_site() {
        use wiremock::matchers::{method, path, query_param_contains};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let dblp_body = r#"{"head":{"vars":["paper","title","doc"]},
            "results":{"bindings":[{
                "paper":{"type":"uri","value":"https://dblp.org/rec/conf/ifaamas/A26"},
                "title":{"type":"literal","value":"DBLP AAMAS Paper."},
                "doc":{"type":"uri","value":"https://doi.org/10.5555/AAMAS.2026"}
            }]},"meta":{"result-size-total":1}}"#;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .and(query_param_contains(
                "query",
                "https://dblp.org/streams/conf/ifaamas",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(dblp_body))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/Proceedings/aamas2026/forms/contents.htm"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let official_body = r#"<html><body>
            <p><strong>Full Research Papers</strong></p>
            <p><a href="../pdfs/p1.pdf">Official AAMAS Paper</a><br>Alice</p>
            </body></html>"#;
        Mock::given(method("GET"))
            .and(path("/Proceedings/aamas2025/forms/contents.htm"))
            .respond_with(ResponseTemplate::new(200).set_body_string(official_body))
            .expect(1)
            .mount(&server)
            .await;

        let scraper = AamasScraper::new()
            .with_interval(Duration::ZERO)
            .with_test_sources(&server.uri(), &format!("{}/sparql", server.uri()));
        let client = reqwest::Client::new();

        let entries_2026 = scraper.fetch_paper_list(&client, 2026).await.unwrap();
        assert_eq!(entries_2026.len(), 1);
        assert_eq!(entries_2026[0].title, "DBLP AAMAS Paper");
        let paper_2026 = scraper
            .fetch_paper_detail(&client, &entries_2026[0])
            .await
            .unwrap();
        assert_eq!(paper_2026.year, 2026);

        let entries_2025 = scraper.fetch_paper_list(&client, 2025).await.unwrap();
        assert_eq!(entries_2025.len(), 1);
        assert_eq!(entries_2025[0].title, "Official AAMAS Paper");
        let paper_2025 = scraper
            .fetch_paper_detail(&client, &entries_2025[0])
            .await
            .unwrap();
        assert_eq!(paper_2025.year, 2025);
    }
}
