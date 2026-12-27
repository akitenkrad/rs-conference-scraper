pub mod api;
pub mod sparql;
pub mod xml;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

use crate::conference::ConferenceScraper;
use crate::scraper::crossref::api::WorkType;
use crate::types::{Paper, PaperListEntry, compute_id};

const DEFAULT_INTERVAL: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone, PartialEq, Eq)]
enum CrossrefFallback {
    Proceedings {
        formal_name: String,
        work_type: WorkType,
    },
    Issn {
        issn: String,
        issue: Option<String>,
    },
}

/// DBLP を利用した会議スクレイパー
///
/// 取得元は SPARQL エンドポイント → Search API → XML Proceedings API の順に試す（MYTASK-3417）．
pub struct DblpScraper {
    conf_id: String,
    conf_name: String,
    dblp_key: String,
    year_range: (u16, u16),
    interval: Duration,
    sparql_endpoint: String,
    main_proceedings_only: bool,
    /// 本会議録に絞るときの追加条件（会議録のキー・巻のサフィックス・PACMSE）
    main_proceedings_filter: sparql::MainProceedingsFilter,
    /// 設定されていれば，ePrint（この base URL）の OAI-PMH とタイトルで照合してアブストラクトを補う
    eprint_abstracts: Option<String>,
    crossref_fallback: Option<CrossrefFallback>,
    crossref_api_url: String,
    crossref_http: reqwest::Client,
    paper_cache: Arc<RwLock<HashMap<String, Paper>>>,
    cached_years: Arc<RwLock<Option<HashSet<u16>>>>,
}

impl DblpScraper {
    pub fn new(
        conf_id: &str,
        conf_name: &str,
        dblp_key: &str,
        year_start: u16,
        year_end: u16,
    ) -> Self {
        Self {
            conf_id: conf_id.to_string(),
            conf_name: conf_name.to_string(),
            dblp_key: dblp_key.to_string(),
            year_range: (year_start, year_end),
            interval: DEFAULT_INTERVAL,
            sparql_endpoint: sparql::SPARQL_ENDPOINT.to_string(),
            main_proceedings_only: false,
            main_proceedings_filter: sparql::MainProceedingsFilter::default(),
            eprint_abstracts: None,
            crossref_fallback: None,
            crossref_api_url: crate::scraper::crossref::api::CROSSREF_API_URL.to_string(),
            crossref_http: crate::scraper::crossref::build_client(),
            paper_cache: Arc::new(RwLock::new(HashMap::new())),
            cached_years: Arc::new(RwLock::new(None)),
        }
    }

    pub fn with_interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }

    /// アブストラクトを ePrint で補う（IACR の会議向け．MYTASK-3420）
    pub fn with_eprint_abstracts(mut self, eprint_base_url: &str) -> Self {
        self.eprint_abstracts = Some(eprint_base_url.to_string());
        self
    }

    pub fn with_crossref_proceedings_fallback(
        mut self,
        formal_name: &str,
        work_type: WorkType,
    ) -> Self {
        self.crossref_fallback = Some(CrossrefFallback::Proceedings {
            formal_name: formal_name.to_string(),
            work_type,
        });
        self
    }

    pub fn with_crossref_issn_fallback(mut self, issn: &str, issue: Option<&str>) -> Self {
        self.crossref_fallback = Some(CrossrefFallback::Issn {
            issn: issn.to_string(),
            issue: issue.map(ToString::to_string),
        });
        self
    }

    /// `conf/{key}/{year}` の本会議録に収録された論文だけを SPARQL で取得する．
    /// 分冊の年（`conf/{key}/{year}-1` 〜 `-4`）も本会議録として扱う．
    pub fn with_main_proceedings_only(mut self) -> Self {
        self.main_proceedings_only = true;
        self
    }

    /// 本会議録のレコードのキーを指定する（既定は stream のキーだけ）．
    /// SANER の 2015〜2024 年の会議録は `conf/wcre/{year}` にあるので `&["saner", "wcre"]` とする．
    /// `with_main_proceedings_only()` のときだけ効く．
    pub fn with_proceedings_keys(mut self, keys: &[&str]) -> Self {
        self.main_proceedings_filter.proceedings_keys =
            keys.iter().map(|k| k.to_string()).collect();
        self
    }

    /// `conf/{key}/{year}{suffix}` の巻も本会議録として扱う（例: ICSE の `seis`）．
    /// `with_main_proceedings_only()` のときだけ効く．
    pub fn with_extra_volume_suffixes(mut self, suffixes: &[&str]) -> Self {
        self.main_proceedings_filter.extra_volume_suffixes =
            suffixes.iter().map(|s| s.to_string()).collect();
        self
    }

    /// 会議の stream に属する論文誌 `journals/{journal}` の論文（`dblp:Article`）も含める．
    /// 論文誌の stream と会議の stream の両方を持つ論文だけが入るので，同じ誌に載る別の会議の号は入らない．
    /// 年は出版年で引く（論文誌の論文には開催年が無い）．
    /// `with_main_proceedings_only()` のときだけ効く．キーの検証はクエリを組むときに行う．
    pub fn with_journal_articles(mut self, journal: &str) -> Self {
        let journal = journal.to_string();
        if !self
            .main_proceedings_filter
            .journal_articles
            .contains(&journal)
        {
            self.main_proceedings_filter.journal_articles.push(journal);
        }
        self
    }

    /// 会議の stream に属する PACMSE 誌の論文（`dblp:Article`）も含める．
    /// FSE は 2024 年から，ISSTA は 2025 年から会議録ではなく PACMSE に載る．
    /// `with_main_proceedings_only()` のときだけ効く．
    pub fn with_pacmse_articles(self) -> Self {
        self.with_journal_articles("pacmse")
    }

    /// アブストラクトの無い論文に，タイトルが一致する ePrint 論文のアブストラクトを付ける．
    /// ePrint を取れなかったときは年ごと失敗にする（付けずに入れると，取得済み扱いになり後から補えない）．
    async fn fill_abstracts(&self, client: &reqwest::Client, papers: &mut [Paper]) -> Result<()> {
        let Some(base_url) = &self.eprint_abstracts else {
            return Ok(());
        };
        let harvest = crate::scraper::eprint::oai::shared_harvest(client, base_url, self.interval)
            .await
            .with_context(|| format!("ePrint abstracts unavailable for {}", self.conf_id))?;
        let mut filled = 0usize;
        for paper in papers.iter_mut().filter(|p| p.r#abstract.is_empty()) {
            if let Some(abs) = harvest.abstract_for(&paper.title) {
                paper.r#abstract = abs.to_string();
                paper.hash = api::compute_hash(&paper.title, &paper.r#abstract);
                filled += 1;
            }
        }
        tracing::info!(
            "{}: abstracts from ePrint for {} of {} papers",
            self.conf_id,
            filled,
            papers.len()
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn with_sparql_endpoint(mut self, endpoint: &str) -> Self {
        self.sparql_endpoint = endpoint.to_string();
        self
    }

    #[cfg(test)]
    fn with_crossref_api_url(mut self, base_url: &str) -> Self {
        self.crossref_api_url = base_url.to_string();
        self
    }

    async fn load_crossref_fallback(&self, year: u16) -> Result<Vec<Paper>> {
        match self.crossref_fallback.as_ref() {
            Some(CrossrefFallback::Proceedings {
                formal_name,
                work_type,
            }) => {
                crate::scraper::crossref::api::fetch_proceedings_for_year_at(
                    &self.crossref_http,
                    &self.crossref_api_url,
                    &self.conf_id,
                    formal_name,
                    *work_type,
                    year,
                    self.interval,
                )
                .await
            }
            Some(CrossrefFallback::Issn { issn, issue }) => {
                crate::scraper::crossref::api::fetch_issn_fallback_for_year_at(
                    &self.crossref_http,
                    &self.crossref_api_url,
                    &self.conf_id,
                    issn,
                    issue.as_deref(),
                    year,
                    self.interval,
                )
                .await
            }
            None => Ok(Vec::new()),
        }
    }

    /// 指定年の論文を DBLP から取得する．SPARQL → Search API → XML の順に試し，
    /// どれかが成功すればそれを返す（空の年も成功として扱う）．全部失敗したら 3 つのエラーをまとめる．
    /// 本会議録限定時は，絞り込みを維持するため SPARQL だけを使う．
    async fn load_year(&self, client: &reqwest::Client, year: u16) -> Result<Vec<Paper>> {
        if self.main_proceedings_only {
            return sparql::fetch_main_proceedings_papers_for_year(
                client,
                &self.sparql_endpoint,
                &self.dblp_key,
                &self.main_proceedings_filter,
                &self.conf_id,
                year,
                self.interval,
            )
            .await;
        }

        let sparql_err = match sparql::fetch_papers_for_year(
            client,
            &self.sparql_endpoint,
            &self.dblp_key,
            &self.conf_id,
            year,
            self.interval,
        )
        .await
        {
            Ok(papers) => return Ok(papers),
            Err(e) => e,
        };
        tracing::warn!(
            "DBLP SPARQL failed ({:#}), falling back to Search API for {} {}",
            sparql_err,
            self.conf_id,
            year
        );

        let api_err = match api::fetch_papers_for_year(
            client,
            &self.dblp_key,
            &self.conf_id,
            year,
            self.interval,
        )
        .await
        {
            Ok(papers) => return Ok(papers),
            Err(e) => e,
        };
        tracing::warn!(
            "DBLP Search API failed ({:#}), falling back to XML proceedings API for {} {}",
            api_err,
            self.conf_id,
            year
        );

        match xml::fetch_papers_xml(client, &self.dblp_key, &self.conf_id, year, self.interval)
            .await
        {
            Ok(papers) => Ok(papers),
            Err(xml_err) => bail!(
                "all DBLP sources failed for {} {}: SPARQL: {:#}; Search API: {:#}; XML: {:#}",
                self.conf_id,
                year,
                sparql_err,
                api_err,
                xml_err
            ),
        }
    }

    /// 指定年の論文がキャッシュになければ DBLP から取得してキャッシュに保存
    async fn ensure_year_cached(&self, client: &reqwest::Client, year: u16) -> Result<()> {
        {
            if let Some(years) = self.cached_years.read().await.as_ref()
                && years.contains(&year)
            {
                return Ok(());
            }
        }

        let mut papers = self.load_year(client, year).await?;
        if papers.is_empty()
            && self.crossref_fallback.is_some()
            && year >= crate::conference::current_year().saturating_sub(1)
        {
            papers = self.load_crossref_fallback(year).await?;
            tracing::info!(
                conference = %self.conf_id,
                year,
                count = papers.len(),
                "used Crossref fallback after DBLP returned no papers"
            );
        }
        self.fill_abstracts(client, &mut papers).await?;

        let mut cache = self.paper_cache.write().await;
        for paper in papers {
            cache.insert(paper.id.clone(), paper);
        }

        let mut years = self.cached_years.write().await;
        let set = years.get_or_insert_with(HashSet::new);
        set.insert(year);

        Ok(())
    }
}

#[async_trait]
impl ConferenceScraper for DblpScraper {
    fn id(&self) -> &str {
        &self.conf_id
    }

    fn name(&self) -> &str {
        &self.conf_name
    }

    fn backend_id(&self) -> &str {
        "dblp"
    }

    fn details_are_local(&self) -> bool {
        true
    }

    #[cfg(test)]
    fn crossref_fallback_for_test(&self) -> Option<String> {
        match self.crossref_fallback.as_ref()? {
            CrossrefFallback::Proceedings {
                formal_name,
                work_type,
            } => Some(format!("{}:{}", work_type.as_str(), formal_name)),
            CrossrefFallback::Issn { issn, issue } => Some(match issue {
                Some(issue) => format!("issn:{issn}:{issue}"),
                None => format!("issn:{issn}"),
            }),
        }
    }

    async fn fetch_years(&self, _client: &reqwest::Client) -> Result<Vec<u16>> {
        Ok((self.year_range.0..=self.year_range.1).collect())
    }

    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>> {
        self.ensure_year_cached(client, year).await?;
        let cache = self.paper_cache.read().await;
        Ok(cache
            .values()
            .filter(|p| p.year == year)
            .map(|p| PaperListEntry {
                title: p.title.clone(),
                authors: p.authors.clone(),
                detail_url: p.url.clone(),
                track: None,
            })
            .collect())
    }

    async fn fetch_paper_detail(
        &self,
        _client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper> {
        let id = compute_id(&entry.title);
        let cache = self.paper_cache.read().await;
        match cache.get(&id) {
            Some(paper) => Ok(paper.clone()),
            None => bail!(
                "Paper not found in cache: '{}'. Was fetch_paper_list called first?",
                entry.title
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_scraper_id_and_name() {
        let scraper = DblpScraper::new("sp", "IEEE S&P", "sp", 1981, 2025);
        assert_eq!(scraper.id(), "sp");
        assert_eq!(scraper.name(), "IEEE S&P");
    }

    #[test]
    fn main_proceedings_only_is_opt_in() {
        let default = DblpScraper::new("uss", "USENIX Security", "uss", 1993, 2013);
        assert!(!default.main_proceedings_only);

        let filtered = default.with_main_proceedings_only();
        assert!(filtered.main_proceedings_only);
    }

    #[test]
    fn main_proceedings_filter_builders_set_their_fields() {
        let default = DblpScraper::new("icse", "ICSE", "icse", 1976, 2026);
        assert!(default.main_proceedings_filter.proceedings_keys.is_empty());
        assert!(
            default
                .main_proceedings_filter
                .extra_volume_suffixes
                .is_empty()
        );
        assert!(default.main_proceedings_filter.journal_articles.is_empty());

        let s = default
            .with_main_proceedings_only()
            .with_proceedings_keys(&["saner", "wcre"])
            .with_extra_volume_suffixes(&["seis"])
            .with_pacmse_articles();
        assert_eq!(
            s.main_proceedings_filter.proceedings_keys,
            vec!["saner", "wcre"]
        );
        assert_eq!(
            s.main_proceedings_filter.extra_volume_suffixes,
            vec!["seis"]
        );
        assert_eq!(s.main_proceedings_filter.journal_articles, vec!["pacmse"]);
    }

    #[test]
    fn journal_articles_builder_accumulates_distinct_keys() {
        let s = DblpScraper::new("cscw", "CSCW", "cscw", 1986, 2026)
            .with_main_proceedings_only()
            .with_journal_articles("pacmhci")
            .with_journal_articles("pacmhci");
        assert_eq!(s.main_proceedings_filter.journal_articles, vec!["pacmhci"]);
        let s = s.with_pacmse_articles();
        assert_eq!(
            s.main_proceedings_filter.journal_articles,
            vec!["pacmhci", "pacmse"]
        );
    }

    #[tokio::test]
    async fn invalid_journal_key_fails_the_year() {
        // 不正なキーはクエリを組む段階で弾かれ，通信しない
        let scraper = DblpScraper::new("cscw", "CSCW", "cscw", 1986, 2026)
            .with_interval(Duration::ZERO)
            .with_main_proceedings_only()
            .with_journal_articles("pacmhci> } #")
            .with_sparql_endpoint("http://127.0.0.1:9/sparql");
        let client = reqwest::Client::new();
        let err = scraper.fetch_paper_list(&client, 2020).await.unwrap_err();
        assert!(
            format!("{:#}", err).contains("invalid DBLP journal key"),
            "{:#}",
            err
        );
    }

    #[tokio::test]
    async fn main_proceedings_only_sends_volume_and_pacmse_conditions() {
        use wiremock::matchers::{method, path, query_param_contains};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let body = r#"{"head": {"vars": ["paper", "title"]},
            "results": {"bindings": [
              {"paper": {"type": "uri", "value": "https://dblp.org/rec/journals/pacmse/A25"},
               "title": {"type": "literal", "value": "PACMSE Paper."}}
            ]}, "meta": {"result-size-total": 1}}"#;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .and(query_param_contains(
                "query",
                "<https://dblp.org/rec/conf/sigsoft/2025-1>",
            ))
            .and(query_param_contains(
                "query",
                "<https://dblp.org/streams/journals/pacmse>",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(1)
            .mount(&server)
            .await;

        let scraper = DblpScraper::new("fse", "ESEC/FSE (FSE)", "sigsoft", 1993, 2026)
            .with_interval(Duration::ZERO)
            .with_main_proceedings_only()
            .with_pacmse_articles()
            .with_sparql_endpoint(&format!("{}/sparql", server.uri()));
        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, 2025).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "PACMSE Paper");
    }

    #[tokio::test]
    async fn test_fetch_years_sp() {
        let scraper = DblpScraper::new("sp", "IEEE S&P", "sp", 1981, 2025);
        let client = reqwest::Client::new();
        let years = scraper.fetch_years(&client).await.unwrap();
        assert_eq!(years.len(), 2025 - 1981 + 1);
        assert_eq!(*years.first().unwrap(), 1981);
        assert_eq!(*years.last().unwrap(), 2025);
    }

    #[tokio::test]
    async fn test_fetch_years_ccs() {
        let scraper = DblpScraper::new("ccs", "CCS", "ccs", 1994, 2025);
        let client = reqwest::Client::new();
        let years = scraper.fetch_years(&client).await.unwrap();
        assert_eq!(*years.first().unwrap(), 1994);
        assert_eq!(*years.last().unwrap(), 2025);
    }

    #[tokio::test]
    async fn test_fetch_years_wsc() {
        let scraper = DblpScraper::new("wsc", "WSC", "wsc", 1968, 2025);
        let client = reqwest::Client::new();
        let years = scraper.fetch_years(&client).await.unwrap();
        assert_eq!(*years.first().unwrap(), 1968);
        assert_eq!(*years.last().unwrap(), 2025);
    }

    #[tokio::test]
    async fn test_paper_cache_roundtrip() {
        let scraper = DblpScraper::new("sp", "IEEE S&P", "sp", 1981, 2025);

        let paper = Paper {
            id: compute_id("Test DBLP Paper"),
            conference: "sp".to_string(),
            year: 2024,
            title: "Test DBLP Paper".to_string(),
            authors: vec!["Alice".to_string(), "Bob".to_string()],
            r#abstract: String::new(),
            url: "https://doi.org/10.1109/SP.2024.001".to_string(),
            pdf_url: None,
            categories: vec![],
            hash: "somehash".to_string(),
        };

        {
            let mut cache = scraper.paper_cache.write().await;
            cache.insert(paper.id.clone(), paper.clone());
        }

        let entry = PaperListEntry {
            title: "Test DBLP Paper".to_string(),
            authors: vec!["Alice".to_string(), "Bob".to_string()],
            detail_url: "https://doi.org/10.1109/SP.2024.001".to_string(),
            track: None,
        };

        let client = reqwest::Client::new();
        let result = scraper.fetch_paper_detail(&client, &entry).await.unwrap();
        assert_eq!(result.title, "Test DBLP Paper");
        assert_eq!(result.id, compute_id("Test DBLP Paper"));
        assert_eq!(result.conference, "sp");
    }

    #[tokio::test]
    async fn test_paper_cache_miss() {
        let scraper = DblpScraper::new("sp", "IEEE S&P", "sp", 1981, 2025);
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
    async fn test_fetch_paper_list_filters_by_year() {
        let scraper = DblpScraper::new("sp", "IEEE S&P", "sp", 2023, 2025);

        // キャッシュに2つの年の論文を入れる
        {
            let mut cache = scraper.paper_cache.write().await;
            cache.insert(
                compute_id("Paper 2024"),
                Paper {
                    id: compute_id("Paper 2024"),
                    conference: "sp".to_string(),
                    year: 2024,
                    title: "Paper 2024".to_string(),
                    authors: vec![],
                    r#abstract: String::new(),
                    url: String::new(),
                    pdf_url: None,
                    categories: vec![],
                    hash: String::new(),
                },
            );
            cache.insert(
                compute_id("Paper 2023"),
                Paper {
                    id: compute_id("Paper 2023"),
                    conference: "sp".to_string(),
                    year: 2023,
                    title: "Paper 2023".to_string(),
                    authors: vec![],
                    r#abstract: String::new(),
                    url: String::new(),
                    pdf_url: None,
                    categories: vec![],
                    hash: String::new(),
                },
            );
        }
        // cached_years にも登録して ensure_year_cached をスキップさせる
        {
            let mut years = scraper.cached_years.write().await;
            let set = years.get_or_insert_with(HashSet::new);
            set.insert(2023);
            set.insert(2024);
        }

        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, 2024).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "Paper 2024");
    }

    #[tokio::test]
    async fn fetch_paper_list_uses_sparql_first() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let body = r#"{"head": {"vars": ["paper", "title", "doc", "ord", "name"]},
            "results": {"bindings": [
              {"paper": {"type": "uri", "value": "https://dblp.org/rec/conf/sp/X26"},
               "title": {"type": "literal", "value": "SPARQL Paper."},
               "doc": {"type": "uri", "value": "https://doi.org/10.1/x"},
               "ord": {"type": "literal", "value": "1"},
               "name": {"type": "literal", "value": "Xavier"}}
            ]}, "meta": {"result-size-total": 1}}"#;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(1)
            .mount(&server)
            .await;

        let scraper = DblpScraper::new("sp", "IEEE S&P", "sp", 1981, 2026)
            .with_interval(Duration::ZERO)
            .with_sparql_endpoint(&format!("{}/sparql", server.uri()));
        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, 2026).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "SPARQL Paper");
        assert_eq!(entries[0].authors, vec!["Xavier"]);

        let paper = scraper
            .fetch_paper_detail(&client, &entries[0])
            .await
            .unwrap();
        assert_eq!(paper.url, "https://doi.org/10.1/x");
        assert_eq!(paper.year, 2026);
    }

    fn empty_sparql() -> &'static str {
        r#"{"head":{"vars":["paper","title"]},
            "results":{"bindings":[]},"meta":{"result-size-total":0}}"#
    }

    fn crossref_proceedings(year: u16) -> String {
        format!(
            r#"{{"message":{{"items":[{{
                "DOI":"10.1145/FALLBACK.A",
                "type":"proceedings-article",
                "title":["Fallback Paper"],
                "container-title":["Proceedings of the {year} ACM Internet Measurement Conference"],
                "published":{{"date-parts":[[{year}]]}}
            }}]}}}}"#
        )
    }

    #[tokio::test]
    async fn recent_empty_dblp_uses_crossref_fallback_without_mailto() {
        use crate::scraper::crossref::api::WorkType;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .respond_with(ResponseTemplate::new(200).set_body_string(empty_sparql()))
            .expect(1)
            .mount(&server)
            .await;
        let year = crate::conference::current_year().saturating_sub(1);
        Mock::given(method("GET"))
            .and(path("/works"))
            .and(header("user-agent", "conf-scraper/0.1"))
            .respond_with(ResponseTemplate::new(200).set_body_string(crossref_proceedings(year)))
            .expect(1)
            .mount(&server)
            .await;

        let scraper = DblpScraper::new("imc", "IMC", "imc", 2001, year)
            .with_interval(Duration::ZERO)
            .with_main_proceedings_only()
            .with_crossref_proceedings_fallback(
                "ACM Internet Measurement Conference",
                WorkType::ProceedingsArticle,
            )
            .with_sparql_endpoint(&format!("{}/sparql", server.uri()))
            .with_crossref_api_url(&server.uri());
        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, year).await.unwrap();
        assert_eq!(entries.len(), 1);
        let paper = scraper
            .fetch_paper_detail(&client, &entries[0])
            .await
            .unwrap();
        assert_eq!(paper.year, year);
        assert_eq!(paper.url, "https://doi.org/10.1145/fallback.a");

        let requests = server.received_requests().await.unwrap();
        let crossref_request = requests
            .iter()
            .find(|request| request.url.path() == "/works")
            .unwrap();
        assert!(!crossref_request.url.as_str().contains("mailto"));
        assert!(crossref_request.headers.iter().all(|(name, value)| {
            !name.as_str().eq_ignore_ascii_case("mailto")
                && !value
                    .to_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .contains("mailto")
        }));
    }

    #[tokio::test]
    async fn dblp_nonempty_failure_and_old_year_do_not_call_crossref() {
        use crate::scraper::crossref::api::WorkType;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let current = crate::conference::current_year();
        for (name, status, body, year, should_error) in [
            (
                "nonempty",
                200,
                r#"{"head":{"vars":["paper","title"]},"results":{"bindings":[
                    {"paper":{"type":"uri","value":"https://dblp.org/rec/conf/imc/A"},
                     "title":{"type":"literal","value":"DBLP Paper."}}
                ]},"meta":{"result-size-total":1}}"#,
                current,
                false,
            ),
            ("failure", 400, "bad request", current, true),
            ("old", 200, empty_sparql(), current.saturating_sub(2), false),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/sparql"))
                .respond_with(ResponseTemplate::new(status).set_body_string(body))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/works"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_string(crossref_proceedings(year)),
                )
                .expect(0)
                .mount(&server)
                .await;

            let scraper = DblpScraper::new("imc", "IMC", "imc", 2001, current)
                .with_interval(Duration::ZERO)
                .with_main_proceedings_only()
                .with_crossref_proceedings_fallback(
                    "ACM Internet Measurement Conference",
                    WorkType::ProceedingsArticle,
                )
                .with_sparql_endpoint(&format!("{}/sparql", server.uri()))
                .with_crossref_api_url(&server.uri());
            let result = scraper
                .fetch_paper_list(&reqwest::Client::new(), year)
                .await;
            assert_eq!(result.is_err(), should_error, "{name}: {result:?}");
            if name == "nonempty" {
                assert_eq!(result.unwrap()[0].title, "DBLP Paper");
            } else if name == "old" {
                assert!(result.unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn empty_or_failed_crossref_fallback_is_not_partial_success() {
        use crate::scraper::crossref::api::WorkType;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let year = crate::conference::current_year();
        for (status, body, should_error) in [
            (200, r#"{"message":{"items":[]}}"#, false),
            (400, "bad request", true),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/sparql"))
                .respond_with(ResponseTemplate::new(200).set_body_string(empty_sparql()))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/works"))
                .respond_with(ResponseTemplate::new(status).set_body_string(body))
                .expect(1)
                .mount(&server)
                .await;

            let scraper = DblpScraper::new("imc", "IMC", "imc", 2001, year)
                .with_interval(Duration::ZERO)
                .with_main_proceedings_only()
                .with_crossref_proceedings_fallback(
                    "ACM Internet Measurement Conference",
                    WorkType::ProceedingsArticle,
                )
                .with_sparql_endpoint(&format!("{}/sparql", server.uri()))
                .with_crossref_api_url(&server.uri());
            let result = scraper
                .fetch_paper_list(&reqwest::Client::new(), year)
                .await;
            assert_eq!(result.is_err(), should_error, "{result:?}");
            if !should_error {
                assert!(result.unwrap().is_empty());
            }
        }
    }

    fn two_paper_sparql() -> &'static str {
        r#"{"head": {"vars": ["paper", "title"]},
            "results": {"bindings": [
              {"paper": {"type": "uri", "value": "https://dblp.org/rec/conf/crypto/A25"},
               "title": {"type": "literal", "value": "Lattice Signatures, Revisited."}},
              {"paper": {"type": "uri", "value": "https://dblp.org/rec/conf/crypto/B25"},
               "title": {"type": "literal", "value": "Not On ePrint."}}
            ]}, "meta": {"result-size-total": 2}}"#
    }

    #[tokio::test]
    async fn eprint_abstracts_fill_matching_titles() {
        use crate::scraper::eprint::oai::tests::{page, record};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .respond_with(ResponseTemplate::new(200).set_body_string(two_paper_sparql()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/eprint/oai"))
            .respond_with(ResponseTemplate::new(200).set_body_string(page(
                &[record(
                    "2025/77",
                    "Lattice signatures revisited",
                    "We revisit.",
                    &[],
                )],
                None,
            )))
            .expect(1)
            .mount(&server)
            .await;

        let scraper = DblpScraper::new("crypto", "CRYPTO", "crypto", 1981, 2026)
            .with_interval(Duration::ZERO)
            .with_sparql_endpoint(&format!("{}/sparql", server.uri()))
            .with_eprint_abstracts(&format!("{}/eprint", server.uri()));
        let client = reqwest::Client::new();
        let entries = scraper.fetch_paper_list(&client, 2025).await.unwrap();
        assert_eq!(entries.len(), 2);
        let mut by_title = HashMap::new();
        for e in &entries {
            let p = scraper.fetch_paper_detail(&client, e).await.unwrap();
            by_title.insert(p.title.clone(), p);
        }
        let a = &by_title["Lattice Signatures, Revisited"];
        assert_eq!(a.r#abstract, "We revisit.");
        assert_eq!(a.hash, api::compute_hash(&a.title, "We revisit."));
        assert_eq!(by_title["Not On ePrint"].r#abstract, "");
    }

    #[tokio::test]
    async fn eprint_failure_fails_the_year() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/sparql"))
            .respond_with(ResponseTemplate::new(200).set_body_string(two_paper_sparql()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/broken/oai"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let scraper = DblpScraper::new("crypto", "CRYPTO", "crypto", 1981, 2026)
            .with_interval(Duration::ZERO)
            .with_sparql_endpoint(&format!("{}/sparql", server.uri()))
            .with_eprint_abstracts(&format!("{}/broken", server.uri()));
        let client = reqwest::Client::new();
        let err = scraper.fetch_paper_list(&client, 2025).await.unwrap_err();
        assert!(
            format!("{:#}", err).contains("ePrint abstracts unavailable"),
            "{:#}",
            err
        );
    }
}
