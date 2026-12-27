pub mod abstract_page;
pub mod list;
pub mod volumes;

use anyhow::{Result, bail};
use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::conference::ConferenceScraper;
use crate::scraper::miniconf::MiniconfState;
use crate::types::{Paper, PaperListEntry};

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);
const MINICONF_HOST: &str = "https://icml.cc";

pub struct IcmlScraper {
    base_url: String,
    miniconf_host: String,
    interval: Duration,
    miniconf: MiniconfState,
    using_miniconf: AtomicBool,
}

impl IcmlScraper {
    pub fn new() -> Self {
        Self {
            base_url: "https://proceedings.mlr.press".to_string(),
            miniconf_host: MINICONF_HOST.to_string(),
            interval: DEFAULT_INTERVAL,
            miniconf: MiniconfState::default(),
            using_miniconf: AtomicBool::new(false),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

#[async_trait]
impl ConferenceScraper for IcmlScraper {
    fn id(&self) -> &str {
        "icml"
    }

    fn name(&self) -> &str {
        "ICML"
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
        self.miniconf.clear().await;
        if year < 2018 {
            bail!("ICML: unsupported year {year}; years before 2018 are unavailable");
        }
        if let Some(volume) = volumes::year_to_volume(year) {
            return list::fetch_paper_list(client, &self.base_url, volume, self.interval).await;
        }

        let latest_volume_year = volumes::available_years()
            .into_iter()
            .max()
            .expect("ICML volume table must not be empty");
        if year <= latest_volume_year {
            bail!("ICML: PMLR volume is not registered for {year}");
        }

        tracing::warn!(
            "ICML {year}: PMLR volume is not registered; add it to src/scraper/icml/volumes.rs; trying {}",
            self.miniconf_host
        );
        let Some(entries) = crate::scraper::miniconf::fetch_entries_optional(
            client,
            &self.miniconf_host,
            "icml",
            year,
            self.id(),
            self.interval,
        )
        .await?
        else {
            return Ok(Vec::new());
        };
        let entries = self.miniconf.replace(entries).await;
        self.using_miniconf.store(true, Ordering::SeqCst);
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
        let year = extract_year_from_volume_url(&entry.detail_url);
        abstract_page::fetch_paper_detail(client, entry, self.id(), year, self.interval).await
    }

    fn details_are_local(&self) -> bool {
        self.using_miniconf.load(Ordering::SeqCst) && self.miniconf.details_are_local()
    }
}

/// URLからボリューム番号を抽出し，年度に変換する
fn extract_year_from_volume_url(url: &str) -> u16 {
    // URL pattern: .../v{VOLUME}/...
    for segment in url.split('/') {
        if let Some(vol_str) = segment.strip_prefix('v')
            && let Ok(vol) = vol_str.parse::<u16>()
        {
            // Reverse lookup: volume -> year
            for year in volumes::available_years() {
                if volumes::year_to_volume(year) == Some(vol) {
                    return year;
                }
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn test_extract_year_from_volume_url() {
        assert_eq!(
            extract_year_from_volume_url("https://proceedings.mlr.press/v235/paper24a.html"),
            2024
        );
        assert_eq!(
            extract_year_from_volume_url("https://proceedings.mlr.press/v202/paper23a.html"),
            2023
        );
        assert_eq!(
            extract_year_from_volume_url("https://example.com/no-volume"),
            0
        );
    }

    #[tokio::test]
    async fn fetch_years_runs_from_2018_through_current_year() {
        let years = IcmlScraper::new()
            .fetch_years(&reqwest::Client::new())
            .await
            .unwrap();
        assert_eq!(years.first(), Some(&2018));
        assert_eq!(years.last(), Some(&crate::conference::current_year()));
        assert_eq!(
            years.len(),
            (crate::conference::current_year() - 2018 + 1) as usize
        );
    }

    #[tokio::test]
    async fn year_after_volume_table_uses_miniconf() {
        let server = MockServer::start().await;
        let year = volumes::available_years().into_iter().max().unwrap() + 1;
        Mock::given(method("GET"))
            .and(path(format!(
                "/static/virtual/data/icml-{year}-orals-posters.json"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"results":[{{"name":"Future ICML Paper","abstract":"Abstract from JSON","authors":[],"eventtype":"Poster","virtualsite_url":"/virtual/{year}/poster/1"}}]}}"#
            )))
            .mount(&server)
            .await;

        let mut scraper = IcmlScraper::new().with_interval(Duration::ZERO);
        scraper.miniconf_host = server.uri();
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), year)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "Future ICML Paper");
        assert!(scraper.details_are_local());
    }

    #[tokio::test]
    async fn unpublished_year_after_volume_table_returns_empty() {
        let server = MockServer::start().await;
        let year = volumes::available_years().into_iter().max().unwrap() + 1;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"results": []}"#))
            .mount(&server)
            .await;

        let mut scraper = IcmlScraper::new().with_interval(Duration::ZERO);
        scraper.miniconf_host = server.uri();
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), year)
            .await
            .unwrap();
        assert!(entries.is_empty());
    }

    #[tokio::test]
    async fn years_before_2018_remain_unsupported() {
        let result = IcmlScraper::new()
            .fetch_paper_list(&reqwest::Client::new(), 2017)
            .await;
        assert!(result.is_err());
    }
}
