pub mod abstract_page;
pub mod list;
pub mod years;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::scraper::miniconf::MiniconfState;
use crate::types::{Paper, PaperListEntry, compute_id};

/// 予稿集サイトに本会議の回が無いときに使う，公式サイトの一覧 JSON (MiniConf)
const MINICONF_HOST: &str = "https://neurips.cc";

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1500);

pub struct NeurIpsScraper {
    base_url: String,
    miniconf_host: String,
    interval: Duration,
    miniconf: MiniconfState,
    /// 現在の年を一覧 JSON から取っているか．
    using_miniconf: AtomicBool,
    /// MiniConf の一覧へ追加した予稿集項目の ID．
    proceedings_detail_ids: RwLock<HashSet<String>>,
    has_proceedings_details: AtomicBool,
}

impl NeurIpsScraper {
    pub fn new() -> Self {
        Self {
            base_url: "https://papers.neurips.cc".to_string(),
            miniconf_host: MINICONF_HOST.to_string(),
            interval: DEFAULT_INTERVAL,
            miniconf: MiniconfState::default(),
            using_miniconf: AtomicBool::new(false),
            proceedings_detail_ids: RwLock::new(HashSet::new()),
            has_proceedings_details: AtomicBool::new(false),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
}

#[async_trait]
impl ConferenceScraper for NeurIpsScraper {
    fn id(&self) -> &str {
        "neurips"
    }

    fn name(&self) -> &str {
        "NeurIPS"
    }

    fn backend_id(&self) -> &str {
        "openreview"
    }

    async fn fetch_years(&self, client: &reqwest::Client) -> Result<Vec<u16>> {
        years::fetch_years(client, &self.base_url, self.interval).await
    }

    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        self.using_miniconf.store(false, Ordering::SeqCst);
        self.has_proceedings_details.store(false, Ordering::SeqCst);
        self.proceedings_detail_ids.write().await.clear();
        self.miniconf.clear().await;
        let entries = list::fetch_paper_list(client, &self.base_url, year, self.interval).await?;
        if has_main_track(&entries) {
            return Ok(entries);
        }
        // 予稿集サイトに本会議の回がまだ載っていない (2025 年は Creative AI の 64 件だけだった)．
        // 公式サイトの一覧 JSON に切り替える．
        tracing::info!(
            "NeurIPS {year}: proceedings site has no main-track papers ({} other entries); using {}",
            entries.len(),
            self.miniconf_host
        );
        let miniconf_entries = crate::scraper::miniconf::fetch_entries_optional(
            client,
            &self.miniconf_host,
            "neurips",
            year,
            self.id(),
            self.interval,
        )
        .await
        .with_context(|| format!("NeurIPS {year}: no main-track papers on the proceedings site"))?;
        let Some(miniconf_entries) = miniconf_entries else {
            if entries.is_empty() {
                return Ok(Vec::new());
            }
            bail!(
                "NeurIPS {year}: proceedings site has no main-track papers ({} other entries) and MiniConf data is not published",
                entries.len()
            );
        };
        let miniconf_ids: HashSet<String> = miniconf_entries
            .iter()
            .map(|entry| entry.paper.id.clone())
            .collect();
        let mut combined_entries = self.miniconf.replace(miniconf_entries).await;
        let proceedings_entries: Vec<PaperListEntry> = entries
            .into_iter()
            .filter(|entry| entry.track.as_deref() == Some("Creative AI"))
            .filter(|entry| !miniconf_ids.contains(&compute_id(&entry.title)))
            .collect();
        let proceedings_detail_ids: HashSet<String> = proceedings_entries
            .iter()
            .map(|entry| compute_id(&entry.title))
            .collect();
        self.has_proceedings_details
            .store(!proceedings_detail_ids.is_empty(), Ordering::SeqCst);
        *self.proceedings_detail_ids.write().await = proceedings_detail_ids;
        combined_entries.extend(proceedings_entries);
        self.using_miniconf.store(true, Ordering::SeqCst);
        Ok(combined_entries)
    }

    async fn fetch_paper_detail(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        if self.using_miniconf.load(Ordering::SeqCst) {
            let id = compute_id(&entry.title);
            let from_proceedings = self.proceedings_detail_ids.read().await.contains(&id);
            if from_proceedings {
                let year = extract_year_from_url(&entry.detail_url).unwrap_or(0);
                return abstract_page::fetch_paper_detail(
                    client,
                    entry,
                    self.id(),
                    year,
                    self.interval,
                )
                .await;
            }
            return self
                .miniconf
                .fetch_paper_detail(client, entry, self.interval, self.name())
                .await;
        }
        let year = extract_year_from_url(&entry.detail_url).unwrap_or(0);
        abstract_page::fetch_paper_detail(client, entry, self.id(), year, self.interval).await
    }

    fn details_are_local(&self) -> bool {
        self.using_miniconf.load(Ordering::SeqCst)
            && !self.has_proceedings_details.load(Ordering::SeqCst)
            && self.miniconf.details_are_local()
    }
}

/// 予稿集サイトの一覧に本会議 (Conference トラック) の論文があるか
fn has_main_track(entries: &[PaperListEntry]) -> bool {
    entries.iter().any(|e| {
        e.track.as_deref() == Some("Conference") && e.detail_url.contains("-Abstract-Conference")
    }) || entries.iter().any(|e| {
        e.track.as_deref() == Some("Conference") && e.detail_url.ends_with("-Abstract.html")
    })
}

fn extract_year_from_url(url: &str) -> Option<u16> {
    // URL pattern: .../paper_files/paper/{YEAR}/hash/...
    let parts: Vec<&str> = url.split('/').collect();
    for (i, part) in parts.iter().enumerate() {
        if *part == "paper"
            && let Some(next) = parts.get(i + 1)
            && let Ok(year) = next.parse::<u16>()
            && (1980..=2030).contains(&year)
        {
            return Some(year);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn entry(url: &str, track: &str) -> PaperListEntry {
        PaperListEntry {
            title: "t".to_string(),
            authors: vec![],
            detail_url: url.to_string(),
            track: Some(track.to_string()),
        }
    }

    #[test]
    fn test_has_main_track() {
        let base = "https://papers.neurips.cc/paper_files/paper";
        // 2025 年の予稿集サイトは Creative AI だけ．
        let creative_only = vec![entry(
            &format!("{base}/2025/hash/a-Abstract-Creative_AI_Track.html"),
            "Creative AI",
        )];
        assert!(!has_main_track(&creative_only));
        let main = vec![entry(
            &format!("{base}/2024/hash/b-Abstract-Conference.html"),
            "Conference",
        )];
        assert!(has_main_track(&main));
        let old = vec![entry(
            &format!("{base}/2019/hash/c-Abstract.html"),
            "Conference",
        )];
        assert!(has_main_track(&old));
        assert!(!has_main_track(&[]));
    }

    #[test]
    fn test_extract_year_from_url() {
        assert_eq!(
            extract_year_from_url(
                "https://papers.neurips.cc/paper_files/paper/2023/hash/abc-Abstract.html"
            ),
            Some(2023)
        );
        assert_eq!(
            extract_year_from_url("https://papers.neurips.cc/paper_files/paper/1987/hash/xyz.html"),
            Some(1987)
        );
        assert_eq!(extract_year_from_url("https://example.com/no-year"), None);
    }

    fn miniconf_json(abstract_text: &str) -> String {
        format!(
            r#"{{"results":[{{"name":"Future Paper","abstract":"{abstract_text}","authors":[{{"fullname":"Ada Lovelace"}}],"eventtype":"Poster","virtualsite_url":"/virtual/2026/poster/123"}}]}}"#
        )
    }

    fn miniconf_json_for(title: &str, abstract_text: &str, year: u16) -> String {
        format!(
            r#"{{"results":[{{"name":"{title}","abstract":"{abstract_text}","authors":[{{"fullname":"MiniConf Author"}}],"eventtype":"Poster","paper_url":"https://openreview.net/forum?id={year}","virtualsite_url":"/virtual/{year}/poster/1"}}]}}"#
        )
    }

    fn test_scraper(server: &MockServer) -> NeurIpsScraper {
        let mut scraper = NeurIpsScraper::new().with_interval(Duration::ZERO);
        scraper.base_url = server.uri();
        scraper.miniconf_host = server.uri();
        scraper
    }

    #[tokio::test]
    async fn proceedings_404_falls_back_to_miniconf_and_fetches_abstract() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2026"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2026-orals-posters.json"))
            .respond_with(ResponseTemplate::new(200).set_body_string(miniconf_json("")))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/virtual/2026/poster/123"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<div class="abstract-text-inner">This is a sufficiently long NeurIPS abstract loaded from the conference paper page.</div>"#,
            ))
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, 2026).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert!(!scraper.details_are_local());
        let paper = scraper
            .fetch_paper_detail(&client, &entries[0])
            .await
            .unwrap();
        assert!(paper.r#abstract.starts_with("This is a sufficiently long"));
    }

    #[tokio::test]
    async fn both_sources_unpublished_return_empty_list() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), 2027)
            .await
            .unwrap();
        assert!(entries.is_empty());
    }

    #[tokio::test]
    async fn non_main_proceedings_without_miniconf_still_fail() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2026"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a href="/paper_files/paper/2026/hash/x-Abstract-Creative_AI_Track.html">Creative Paper</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2026-orals-posters.json"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let result = test_scraper(&server)
            .fetch_paper_list(&reqwest::Client::new(), 2026)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn miniconf_with_all_abstracts_has_local_details() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2026"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2026-orals-posters.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(miniconf_json("Already in JSON")),
            )
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), 2026)
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert!(scraper.details_are_local());
    }

    #[tokio::test]
    async fn creative_only_proceedings_are_merged_and_details_use_each_source() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2025"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a href="/paper_files/paper/2025/hash/creative-Abstract-Creative_AI_Track.html">Creative Paper</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2025-orals-posters.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(miniconf_json_for(
                    "Main Paper",
                    "Abstract from MiniConf JSON",
                    2025,
                )),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/paper_files/paper/2025/hash/creative-Abstract-Creative_AI_Track.html",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<html><head>
                    <meta name="citation_title" content="Creative Paper">
                    <meta name="citation_author" content="Proceedings Author">
                </head><body>
                    <blockquote>Abstract from the proceedings page.</blockquote>
                    <span class="paper-track">Creative AI Track</span>
                </body></html>"#,
            ))
            .expect(1)
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, 2025).await.unwrap();

        assert_eq!(entries.len(), 2);
        assert!(!scraper.details_are_local());
        let main = entries
            .iter()
            .find(|entry| entry.title == "Main Paper")
            .unwrap();
        let creative = entries
            .iter()
            .find(|entry| entry.title == "Creative Paper")
            .unwrap();
        assert_eq!(creative.track.as_deref(), Some("Creative AI"));

        let main_paper = scraper.fetch_paper_detail(&client, main).await.unwrap();
        let creative_paper = scraper.fetch_paper_detail(&client, creative).await.unwrap();
        assert_eq!(main_paper.r#abstract, "Abstract from MiniConf JSON");
        assert_eq!(main_paper.authors, vec!["MiniConf Author"]);
        assert_eq!(
            creative_paper.r#abstract,
            "Abstract from the proceedings page."
        );
        assert_eq!(creative_paper.authors, vec!["Proceedings Author"]);
        assert_eq!(creative_paper.categories, vec!["Creative AI"]);
    }

    #[tokio::test]
    async fn datasets_entries_are_not_merged_into_miniconf() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2025"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a href="/paper_files/paper/2025/hash/data-Abstract-Datasets_and_Benchmarks.html">Dataset Paper</a>
                   <a href="/paper_files/paper/2025/hash/creative-Abstract-Creative_AI_Track.html">Creative Paper</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2025-orals-posters.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(miniconf_json_for(
                    "Main Paper",
                    "Main abstract",
                    2025,
                )),
            )
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), 2025)
            .await
            .unwrap();

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Main Paper");
        assert_eq!(entries[1].title, "Creative Paper");
        assert!(!entries.iter().any(|entry| entry.title == "Dataset Paper"));
        assert!(!scraper.details_are_local());
    }

    #[tokio::test]
    async fn creative_title_already_in_miniconf_is_not_merged() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2025"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a href="/paper_files/paper/2025/hash/shared-Abstract-Creative_AI.html">Shared Title</a>
                   <a href="/paper_files/paper/2025/hash/unique-Abstract-Creative_AI_Track.html">Unique Creative Paper</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2025-orals-posters.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(miniconf_json_for(
                    "Shared Title",
                    "MiniConf wins",
                    2025,
                )),
            )
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), 2025)
            .await
            .unwrap();

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title, "Shared Title");
        assert_eq!(
            entries[0].detail_url,
            "https://openreview.net/forum?id=2025"
        );
        assert_eq!(entries[1].title, "Unique Creative Paper");
        assert!(!scraper.details_are_local());
    }

    #[tokio::test]
    async fn proceedings_with_main_and_creative_tracks_are_returned_unchanged() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2024"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a href="/paper_files/paper/2024/hash/main-Abstract-Conference.html">Main Paper</a>
                   <a href="/paper_files/paper/2024/hash/creative-Abstract-Creative_AI_Track.html">Creative Paper</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2024-orals-posters.json"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let entries = scraper
            .fetch_paper_list(&reqwest::Client::new(), 2024)
            .await
            .unwrap();

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].track.as_deref(), Some("Conference"));
        assert_eq!(entries[1].track.as_deref(), Some("Creative AI"));
    }

    #[tokio::test]
    async fn changing_year_clears_creative_detail_source_state() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2025"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"<a href="/paper_files/paper/2025/hash/reused-Abstract-Creative_AI_Track.html">Reused Title</a>"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2025-orals-posters.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(miniconf_json_for(
                    "First Main Paper",
                    "First main abstract",
                    2025,
                )),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/paper_files/paper/2026"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/static/virtual/data/neurips-2026-orals-posters.json"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(miniconf_json_for(
                    "Reused Title",
                    "Second year MiniConf abstract",
                    2026,
                )),
            )
            .mount(&server)
            .await;

        let scraper = test_scraper(&server);
        let client = reqwest::Client::new();
        let first_entries = scraper.fetch_paper_list(&client, 2025).await.unwrap();
        assert_eq!(first_entries.len(), 2);
        assert!(!scraper.details_are_local());

        let second_entries = scraper.fetch_paper_list(&client, 2026).await.unwrap();
        assert_eq!(second_entries.len(), 1);
        assert!(scraper.details_are_local());
        let paper = scraper
            .fetch_paper_detail(&client, &second_entries[0])
            .await
            .unwrap();
        assert_eq!(paper.r#abstract, "Second year MiniConf abstract");
        assert_eq!(paper.authors, vec!["MiniConf Author"]);
    }
}
