use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;

use crate::scraper::crossref::api::WorkType;
use crate::types::{Paper, PaperListEntry};

/// 年の上限として使う「今年」（ローカル時刻）．
///
/// 上限を固定値で持つと毎年取り残しが出るため，範囲で年を持つスクレイパーはこれを上限にする．
/// まだ開催されていない回を指定した場合は，取得元に無いので 0 件になる．
pub fn current_year() -> u16 {
    use chrono::Datelike;
    chrono::Local::now().year() as u16
}

/// 会議スクレイパーの共通インターフェース
// `async_trait` が生成する関数に付く `#[must_use]` が，戻り値の `Pin<Box<dyn Future>>` の
// `#[must_use]` と重なって `clippy::double_must_use` になる．生成コード由来なのでここで抑える．
#[allow(clippy::double_must_use)]
#[async_trait]
pub trait ConferenceScraper: Send + Sync {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    /// バックエンドサイトの識別子（レートリミッター共有に使用）
    fn backend_id(&self) -> &str;
    async fn fetch_years(&self, client: &reqwest::Client) -> Result<Vec<u16>>;
    async fn fetch_paper_list(
        &self,
        client: &reqwest::Client,
        year: u16,
    ) -> Result<Vec<PaperListEntry>>;
    async fn fetch_paper_detail(
        &self,
        client: &reqwest::Client,
        entry: &PaperListEntry,
    ) -> Result<Paper>;
    /// `fetch_paper_detail` が通信せず手元のデータから返すか．
    /// true なら sync は論文ごとの取得間隔の待ちを飛ばす（一覧の取得では従来どおり待つ）．
    fn details_are_local(&self) -> bool {
        false
    }

    #[cfg(test)]
    fn crossref_fallback_for_test(&self) -> Option<String> {
        None
    }
}

/// 対応会議の一覧 (ID, 表示名, 分野)
pub fn list_conferences() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        // NLP
        ("acl", "ACL", "NLP"),
        ("emnlp", "EMNLP", "NLP"),
        ("naacl", "NAACL", "NLP"),
        ("coling", "COLING", "NLP"),
        ("eacl", "EACL", "NLP"),
        ("aacl", "AACL", "NLP"),
        ("lrec", "LREC", "NLP"),
        ("conll", "CoNLL", "NLP"),
        ("semeval", "SemEval", "NLP"),
        ("sigdial", "SIGDIAL", "NLP"),
        ("ijcnlp", "IJCNLP", "NLP"),
        ("wmt", "WMT", "NLP"),
        // Computer Vision
        ("cvpr", "CVPR", "CV"),
        ("iccv", "ICCV", "CV"),
        // Machine Learning
        ("iclr", "ICLR", "ML"),
        ("icml", "ICML", "ML"),
        ("neurips", "NeurIPS", "ML"),
        // Security
        ("usenix-security", "USENIX Security", "Security"),
        ("ndss", "NDSS", "Security"),
        // Multi-Agent Systems
        ("aamas", "AAMAS", "Multi-Agent"),
        // Security
        ("sp", "IEEE S&P", "Security"),
        ("ccs", "CCS", "Security"),
        ("infocom", "IEEE INFOCOM", "Networking"),
        ("icdm", "IEEE ICDM", "Data Mining"),
        ("cns", "IEEE CNS", "Security"),
        ("dsn", "IEEE/IFIP DSN", "Security"),
        ("raid", "RAID", "Security"),
        ("esorics", "ESORICS", "Security"),
        ("dimva", "DIMVA", "Security"),
        ("acsac", "ACSAC", "Security"),
        ("soups", "SOUPS", "Security"),
        ("weis", "WEIS", "Security"),
        ("gamesec", "GameSec", "Security"),
        ("jcybersec", "Journal of Cybersecurity", "Security"),
        // Human-Computer Interaction
        ("chi", "CHI", "HCI"),
        ("cscw", "CSCW", "HCI"),
        // Software Engineering
        ("icse", "ICSE", "Software Engineering"),
        ("fse", "ESEC/FSE (FSE)", "Software Engineering"),
        ("ase", "ASE", "Software Engineering"),
        ("issta", "ISSTA", "Software Engineering"),
        ("msr", "MSR", "Software Engineering"),
        ("icsme", "ICSME (ICSM)", "Software Engineering"),
        ("saner", "SANER", "Software Engineering"),
        ("esem", "ESEM", "Software Engineering"),
        ("tse", "IEEE TSE", "Software Engineering"),
        ("tosem", "ACM TOSEM", "Software Engineering"),
        (
            "emse",
            "Empirical Software Engineering (EMSE)",
            "Software Engineering",
        ),
        // Web と社会的メディア
        ("www", "The Web Conference (WWW)", "Web"),
        ("icwsm", "ICWSM", "Web"),
        // AI 全般
        ("aaai", "AAAI", "AI"),
        ("ijcai", "IJCAI", "AI"),
        // ACM
        ("kdd", "KDD", "Data Mining"),
        ("sigcomm", "ACM SIGCOMM", "Networking"),
        ("imc", "IMC", "Networking"),
        // Cryptography
        ("crypto", "CRYPTO", "Cryptography"),
        ("eurocrypt", "EUROCRYPT", "Cryptography"),
        ("asiacrypt", "ASIACRYPT", "Cryptography"),
        // Simulation
        ("jasss", "JASSS", "Simulation"),
        ("wsc", "WSC", "Simulation"),
        ("sng", "Simulation & Gaming", "Simulation"),
        // Sociology
        ("jms", "J. Math. Sociol.", "Sociology"),
        // Management
        ("mnsc", "Management Science", "Management"),
        // Risk
        ("risa", "Risk Analysis", "Risk"),
        // Japanese journals (CiNii Research)
        ("tjsai", "人工知能学会論文誌", "Japanese"),
        ("ipsj-jnl", "情報処理学会論文誌", "Japanese"),
        ("ieice-d", "電子情報通信学会論文誌D", "Japanese"),
        (
            "jasag-sng",
            "シミュレーション&ゲーミング (JASAG)",
            "Simulation",
        ),
        // Preprint
        ("eprint", "IACR ePrint", "Cryptography"),
    ]
}

/// arXivにプレプリントが存在しうる会議かどうかを返す
///
/// NLP/ML/CV系の会議はarXivプレプリントが一般的だが，
/// IEEE/ACM系のネットワーク・セキュリティ会議やシミュレーション会議では
/// arXivプレプリントがほぼ存在しないためスキップして高速化する．
pub fn has_arxiv_preprints(conference_id: &str) -> bool {
    matches!(
        conference_id,
        // NLP (ACL Anthology系)
        "acl" | "emnlp" | "naacl" | "coling" | "eacl" | "aacl"
        | "lrec" | "conll" | "semeval" | "sigdial" | "ijcnlp" | "wmt"
        // ML
        | "neurips" | "iclr" | "icml"
        // CV
        | "cvpr" | "iccv"
        // HCI (CSCW．2017 年からの PACM HCI 誌の論文は arXiv 版があることが多い)
        | "cscw"
        // AI 全般 (IJCAI は ML 寄りの論文が多く arXiv への投稿が一般的)
        | "ijcai"
        // GameSec (LNCS．Springer の要約は S2/OpenAlex で欠けやすく，arXiv 版が多い)
        | "gamesec"
        // Cryptography (ePrint経由でarXiv投稿もある)
        | "crypto" | "eurocrypt" | "asiacrypt" | "eprint"
        // Software Engineering (arXiv の cs.SE への投稿が一般的)
        | "icse" | "fse" | "ase" | "issta" | "msr" | "icsme" | "saner" | "esem"
    )
}

/// 会議IDからスクレイパーインスタンスを取得
pub fn get_scraper(id: &str, interval: std::time::Duration) -> Result<Arc<dyn ConferenceScraper>> {
    match id {
        "acl" | "emnlp" | "naacl" | "coling" | "eacl" | "aacl" | "lrec" | "conll" | "semeval"
        | "sigdial" | "ijcnlp" | "wmt" => {
            let name = list_conferences()
                .into_iter()
                .find(|(cid, _, _)| *cid == id)
                .map(|(_, name, _)| name)
                .unwrap();
            Ok(Arc::new(
                crate::scraper::acl::AclAnthologyScraper::new(id, name).with_interval(interval),
            ))
        }
        "cvpr" => Ok(Arc::new(
            crate::scraper::cvf::CvfScraper::new("cvpr", "CVPR", "CVPR").with_interval(interval),
        )),
        "iccv" => Ok(Arc::new(
            crate::scraper::cvf::CvfScraper::new("iccv", "ICCV", "ICCV").with_interval(interval),
        )),
        "iclr" => Ok(Arc::new(
            crate::scraper::iclr::IclrScraper::new().with_interval(interval),
        )),
        "icml" => Ok(Arc::new(
            crate::scraper::icml::IcmlScraper::new().with_interval(interval),
        )),
        "neurips" => Ok(Arc::new(
            crate::scraper::neurips::NeurIpsScraper::new().with_interval(interval),
        )),
        "usenix-security" => Ok(Arc::new(
            crate::scraper::usenix::UsenixScraper::new().with_interval(interval),
        )),
        "ndss" => Ok(Arc::new(
            crate::scraper::ndss::NdssScraper::new().with_interval(interval),
        )),
        "aamas" => Ok(Arc::new(
            crate::scraper::aamas::AamasScraper::new().with_interval(interval),
        )),
        // IACR の会議 (DBLP)．アブストラクトは ePrint の OAI-PMH とタイトルで照合して補う（MYTASK-3420）．
        // CryptoDB (iacr.org/cryptodb/data) は robots.txt で禁止されているので使わない．
        "crypto" | "eurocrypt" | "asiacrypt" => {
            let name = list_conferences()
                .into_iter()
                .find(|(cid, _, _)| *cid == id)
                .map(|(_, name, _)| name)
                .unwrap();
            let start = match id {
                "crypto" => 1981,
                "eurocrypt" => 1985,
                _ => 1991,
            };
            Ok(Arc::new(
                crate::scraper::dblp::DblpScraper::new(id, name, id, start, current_year())
                    .with_interval(interval)
                    .with_eprint_abstracts(crate::scraper::eprint::EPRINT_BASE_URL),
            ))
        }
        // DBLP API
        "sp" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("sp", "IEEE S&P", "sp", 1981, current_year())
                .with_interval(interval),
        )),
        "ccs" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("ccs", "CCS", "ccs", 1994, current_year())
                .with_interval(interval)
                .with_crossref_proceedings_fallback(
                    "ACM SIGSAC Conference on Computer and Communications Security",
                    WorkType::ProceedingsArticle,
                ),
        )),
        "wsc" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("wsc", "WSC", "wsc", 1968, current_year())
                .with_interval(interval)
                .with_crossref_proceedings_fallback(
                    "Winter Simulation Conference",
                    WorkType::ProceedingsArticle,
                ),
        )),
        // IEEE conferences (DBLP)
        "infocom" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "infocom",
                "IEEE INFOCOM",
                "infocom",
                1982,
                current_year(),
            )
            .with_interval(interval),
        )),
        "icdm" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "icdm",
                "IEEE ICDM",
                "icdm",
                2001,
                current_year(),
            )
            .with_interval(interval)
            .with_crossref_proceedings_fallback(
                "International Conference on Data Mining",
                WorkType::ProceedingsArticle,
            ),
        )),
        "cns" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("cns", "IEEE CNS", "cns", 2013, current_year())
                .with_interval(interval),
        )),
        "dsn" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "dsn",
                "IEEE/IFIP DSN",
                "dsn",
                2000,
                current_year(),
            )
            .with_interval(interval),
        )),
        // Security conferences (DBLP)
        "raid" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("raid", "RAID", "raid", 1998, current_year())
                .with_interval(interval),
        )),
        "esorics" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "esorics",
                "ESORICS",
                "esorics",
                1990,
                current_year(),
            )
            .with_interval(interval),
        )),
        "dimva" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("dimva", "DIMVA", "dimva", 2004, current_year())
                .with_interval(interval)
                .with_crossref_proceedings_fallback(
                    "Detection of Intrusions and Malware, and Vulnerability Assessment",
                    WorkType::BookChapter,
                ),
        )),
        "acsac" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("acsac", "ACSAC", "acsac", 1985, current_year())
                .with_interval(interval)
                .with_crossref_proceedings_fallback(
                    "Annual Computer Security Applications Conference",
                    WorkType::ProceedingsArticle,
                ),
        )),
        // セキュリティの経済学．DBLP に新しい回が無いので公式サイトのプログラムの頁から取る
        "weis" => Ok(Arc::new(
            crate::scraper::weis::WeisScraper::new().with_interval(interval),
        )),
        // 使える安全性 (DBLP．USENIX の頁から要約は enrich で補う)
        "soups" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("soups", "SOUPS", "soups", 2005, current_year())
                .with_interval(interval),
        )),
        // CHI (DBLP)．本会議録だけに絞る (Extended Abstracts などの併催の巻を除く)
        "chi" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("chi", "CHI", "chi", 1982, current_year())
                .with_interval(interval)
                .with_main_proceedings_only(),
        )),
        // CSCW (DBLP)．2016 年までは本会議録 `conf/cscw/{year}` (companion の `{year}c` は除く)．
        // 2017 年からの本論文は PACM HCI 誌 (dblp:Article) に載るので，それも含める．
        // PACM HCI には CHI PLAY・GROUP などの号もあるが，`conf/cscw` の stream を持つ論文だけに絞られる．
        // 誌の論文には開催年が無く，年は出版年で引く (2025 年は号が "2"・"7" と番号なので号では絞らない)
        "cscw" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("cscw", "CSCW", "cscw", 1986, current_year())
                .with_interval(interval)
                .with_main_proceedings_only()
                .with_journal_articles("pacmhci"),
        )),
        // The Web Conference (DBLP)．本会議録だけに絞る (Companion の巻を除く)
        "www" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "www",
                "The Web Conference (WWW)",
                "www",
                1994,
                current_year(),
            )
            .with_interval(interval)
            .with_main_proceedings_only(),
        )),
        // ICWSM (DBLP)
        "icwsm" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("icwsm", "ICWSM", "icwsm", 2007, current_year())
                .with_interval(interval)
                .with_main_proceedings_only()
                .with_crossref_issn_fallback("2334-0770", None),
        )),
        // AAAI (DBLP)．本会議録だけに絞る (併催のシンポジウムなどを除く)
        "aaai" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("aaai", "AAAI", "aaai", 1980, current_year())
                .with_interval(interval)
                .with_main_proceedings_only(),
        )),
        // IJCAI (DBLP)．本会議録だけに絞る指定は付けない．IJCAI-99 の本会議録の
        // レコードが `conf/ijcai/99` で `conf/ijcai/1999` に一致せず，その年が丸ごと 0 件になるため
        "ijcai" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("ijcai", "IJCAI", "ijcai", 1969, current_year())
                .with_interval(interval),
        )),
        // ゲーム理論とセキュリティ (DBLP)．LNCS で出版年が翌年にずれるが，DBLP 型は開催年で引く
        "gamesec" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "gamesec",
                "GameSec",
                "gamesec",
                2010,
                current_year(),
            )
            .with_interval(interval),
        )),
        // ソフトウェア工学の会議 (DBLP)．どれも本会議録だけに絞る (companion・ワークショップの巻を除く)
        // ICSE．社会的影響の研究に要る SEIS トラック (`conf/icse/{year}seis`，2017〜) も本会議録に含める
        "icse" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("icse", "ICSE", "icse", 1976, current_year())
                .with_interval(interval)
                .with_main_proceedings_only()
                .with_extra_volume_suffixes(&["seis"]),
        )),
        // ESEC/FSE．2024 年から会議録ではなく PACMSE 誌 (dblp:Article) に載るので，それも含める．
        // 1997・1999 年の合同開催の会議録は `conf/esec/{year}` (LNCS) にあるので，そのキーも引く
        "fse" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "fse",
                "ESEC/FSE (FSE)",
                "sigsoft",
                1993,
                current_year(),
            )
            .with_interval(interval)
            .with_main_proceedings_only()
            .with_proceedings_keys(&["sigsoft", "esec"])
            .with_pacmse_articles(),
        )),
        "ase" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("ase", "ASE", "kbse", 1991, current_year())
                .with_interval(interval)
                .with_main_proceedings_only()
                .with_crossref_proceedings_fallback(
                    "International Conference on Automated Software Engineering",
                    WorkType::ProceedingsArticle,
                ),
        )),
        // ISSTA．2025 年から PACMSE 誌に載るので，それも含める
        "issta" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("issta", "ISSTA", "issta", 1989, current_year())
                .with_interval(interval)
                .with_main_proceedings_only()
                .with_pacmse_articles()
                .with_crossref_issn_fallback("2994-970X", Some("ISSTA")),
        )),
        "msr" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("msr", "MSR", "msr", 2004, current_year())
                .with_interval(interval)
                .with_main_proceedings_only(),
        )),
        "icsme" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "icsme",
                "ICSME (ICSM)",
                "icsm",
                1988,
                current_year(),
            )
            .with_interval(interval)
            .with_main_proceedings_only(),
        )),
        // SANER．stream は `conf/saner` だが，2015〜2024 年の会議録のレコードは `conf/wcre/{year}`
        "saner" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("saner", "SANER", "saner", 2015, current_year())
                .with_interval(interval)
                .with_main_proceedings_only()
                .with_proceedings_keys(&["saner", "wcre"]),
        )),
        "esem" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("esem", "ESEM", "esem", 2007, current_year())
                .with_interval(interval)
                .with_main_proceedings_only(),
        )),
        // ソフトウェア工学の論文誌 (Crossref)．ISSN は Crossref で確かめたもの
        // IEEE TSE．印刷版・電子版に加え，Crossref に載る 3 つ目の ISSN 2326-3881 も引く (DOI で重複を除く)
        "tse" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "tse",
                "IEEE TSE",
                "0098-5589",
                1975,
                current_year(),
            )
            .with_additional_issns(&["1939-3520", "2326-3881"])
            .with_interval(interval),
        )),
        // ACM TOSEM (ISSN 1049-331X / 1557-7392)
        "tosem" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "tosem",
                "ACM TOSEM",
                "1049-331X",
                1992,
                current_year(),
            )
            .with_additional_issns(&["1557-7392"])
            .with_interval(interval),
        )),
        // Empirical Software Engineering (Springer, ISSN 1382-3256 / 1573-7616)
        "emse" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "emse",
                "Empirical Software Engineering (EMSE)",
                "1382-3256",
                1996,
                current_year(),
            )
            .with_additional_issns(&["1573-7616"])
            .with_interval(interval),
        )),
        // ACM conferences (DBLP)
        "kdd" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("kdd", "KDD", "kdd", 1995, current_year())
                .with_interval(interval),
        )),
        "sigcomm" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new(
                "sigcomm",
                "ACM SIGCOMM",
                "sigcomm",
                1988,
                current_year(),
            )
            .with_interval(interval),
        )),
        "imc" => Ok(Arc::new(
            crate::scraper::dblp::DblpScraper::new("imc", "IMC", "imc", 2001, current_year())
                .with_interval(interval)
                .with_crossref_proceedings_fallback(
                    "ACM Internet Measurement Conference",
                    WorkType::ProceedingsArticle,
                ),
        )),
        "eprint" => Ok(Arc::new(
            crate::scraper::eprint::EprintScraper::new().with_interval(interval),
        )),
        "jasss" => Ok(Arc::new(
            crate::scraper::jasss::JasssScraper::new().with_interval(interval),
        )),
        // Journal of Mathematical Sociology (Crossref, ISSN 0022-250X)
        "jms" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "jms",
                "J. Math. Sociol.",
                "0022-250X",
                1971,
                current_year(),
            )
            .with_interval(interval),
        )),
        // Simulation & Gaming (SAGE, Crossref, ISSN 1046-8781)
        "sng" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "sng",
                "Simulation & Gaming",
                "1046-8781",
                1976,
                current_year(),
            )
            .with_interval(interval),
        )),
        // Management Science (INFORMS, Crossref, ISSN 0025-1909 / 1526-5501)
        "mnsc" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "mnsc",
                "Management Science",
                "0025-1909",
                1954,
                current_year(),
            )
            .with_additional_issns(&["1526-5501"])
            .with_interval(interval),
        )),
        // Risk Analysis (Wiley, Crossref, ISSN 0272-4332 / 1539-6924)
        "risa" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "risa",
                "Risk Analysis",
                "0272-4332",
                1981,
                current_year(),
            )
            .with_additional_issns(&["1539-6924"])
            .with_interval(interval),
        )),
        // Journal of Cybersecurity (OUP, Crossref, ISSN 2057-2085 / 2057-2093)
        "jcybersec" => Ok(Arc::new(
            crate::scraper::crossref::CrossrefScraper::new(
                "jcybersec",
                "Journal of Cybersecurity",
                "2057-2085",
                2015,
                current_year(),
            )
            .with_additional_issns(&["2057-2093"])
            .with_interval(interval),
        )),
        // CiNii Research API (和文ジャーナル)．appid は環境変数 `CINII_APPID` 必須．
        "tjsai" | "ipsj-jnl" | "ieice-d" | "jasag-sng" => {
            let appid = std::env::var("CINII_APPID")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "CINII_APPID environment variable is required for CiNii Research API \
                         (conference '{}'). Get one at https://support.nii.ac.jp/ja/cir/r_opensearch",
                        id
                    )
                })?;
            let (name, issn, year_start, year_end) = match id {
                "tjsai" => ("人工知能学会論文誌", "1346-8030", 1986_u16, current_year()),
                "ipsj-jnl" => ("情報処理学会論文誌", "1882-7764", 1960_u16, current_year()),
                "ieice-d" => (
                    "電子情報通信学会論文誌D",
                    "1881-0225",
                    1985_u16,
                    current_year(),
                ),
                "jasag-sng" => (
                    "シミュレーション&ゲーミング (JASAG)",
                    "2434-0472",
                    1991_u16,
                    current_year(),
                ),
                _ => unreachable!(),
            };
            Ok(Arc::new(
                crate::scraper::cinii::CiniiScraper::new(
                    id, name, issn, &appid, year_start, year_end,
                )
                .with_interval(interval),
            ))
        }
        _ => bail!(
            "Unknown conference: '{}'. Use 'list-conferences' to see available conferences.",
            id
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::time::Duration;

    /// 2026-11 に足した取得元 (ID, 表示名, 分野)
    const ADDED_2026_11: [(&str, &str, &str); 5] = [
        ("mnsc", "Management Science", "Management"),
        ("risa", "Risk Analysis", "Risk"),
        ("jcybersec", "Journal of Cybersecurity", "Security"),
        ("gamesec", "GameSec", "Security"),
        ("ijcai", "IJCAI", "AI"),
    ];

    #[test]
    fn conference_ids_are_unique() {
        let ids: Vec<&str> = list_conferences()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        let unique: HashSet<&str> = ids.iter().copied().collect();
        assert_eq!(ids.len(), unique.len(), "duplicate id in {:?}", ids);
    }

    #[test]
    fn added_venues_are_listed_with_name_and_field() {
        let all = list_conferences();
        for expected in ADDED_2026_11 {
            assert!(all.contains(&expected), "missing {:?}", expected);
        }
    }

    #[test]
    fn added_venues_build_scrapers_with_matching_id_and_backend() {
        for (id, name, _) in ADDED_2026_11 {
            let s = get_scraper(id, Duration::from_millis(0)).unwrap();
            assert_eq!(s.id(), id);
            assert_eq!(s.name(), name);
            let backend = match id {
                "gamesec" | "ijcai" => "dblp",
                _ => "crossref",
            };
            assert_eq!(s.backend_id(), backend, "{}", id);
        }
    }

    #[tokio::test]
    async fn added_venues_start_at_their_first_year() {
        let client = reqwest::Client::new();
        for (id, first) in [
            ("mnsc", 1954),
            ("risa", 1981),
            ("jcybersec", 2015),
            ("gamesec", 2010),
            ("ijcai", 1969),
        ] {
            let s = get_scraper(id, Duration::from_millis(0)).unwrap();
            let years = s.fetch_years(&client).await.unwrap();
            assert_eq!(years.first().copied(), Some(first), "{}", id);
            assert_eq!(years.last().copied(), Some(current_year()), "{}", id);
        }
    }

    /// CiNii の誌 (環境変数 `CINII_APPID` が要る) を除き，一覧の ID はすべてスクレイパーを作れる
    #[test]
    fn every_listed_id_except_cinii_builds_a_scraper() {
        for (id, _, _) in list_conferences() {
            if matches!(id, "tjsai" | "ipsj-jnl" | "ieice-d" | "jasag-sng") {
                continue;
            }
            assert!(get_scraper(id, Duration::from_millis(0)).is_ok(), "{}", id);
        }
    }

    /// ソフトウェア工学の会議 (ID, 表示名, 開始年)
    const SOFTWARE_ENGINEERING: [(&str, &str, u16); 8] = [
        ("icse", "ICSE", 1976),
        ("fse", "ESEC/FSE (FSE)", 1993),
        ("ase", "ASE", 1991),
        ("issta", "ISSTA", 1989),
        ("msr", "MSR", 2004),
        ("icsme", "ICSME (ICSM)", 1988),
        ("saner", "SANER", 2015),
        ("esem", "ESEM", 2007),
    ];

    #[tokio::test]
    async fn software_engineering_venues_are_dblp_scrapers_with_arxiv_tier() {
        let all = list_conferences();
        let client = reqwest::Client::new();
        for (id, name, first) in SOFTWARE_ENGINEERING {
            assert!(
                all.contains(&(id, name, "Software Engineering")),
                "missing {}",
                id
            );
            let s = get_scraper(id, Duration::from_millis(0)).unwrap();
            assert_eq!(s.id(), id);
            assert_eq!(s.name(), name);
            assert_eq!(s.backend_id(), "dblp", "{}", id);
            let years = s.fetch_years(&client).await.unwrap();
            assert_eq!(years.first().copied(), Some(first), "{}", id);
            assert_eq!(years.last().copied(), Some(current_year()), "{}", id);
            assert!(has_arxiv_preprints(id), "{}", id);
        }
    }

    /// 2026-11-30 に足した場 (ID, 表示名, 分野, 取得元, 開始年)
    const ADDED_2026_11_30: [(&str, &str, &str, &str, u16); 4] = [
        ("cscw", "CSCW", "HCI", "dblp", 1986),
        ("tse", "IEEE TSE", "Software Engineering", "crossref", 1975),
        (
            "tosem",
            "ACM TOSEM",
            "Software Engineering",
            "crossref",
            1992,
        ),
        (
            "emse",
            "Empirical Software Engineering (EMSE)",
            "Software Engineering",
            "crossref",
            1996,
        ),
    ];

    #[tokio::test]
    async fn cscw_and_software_engineering_journals_are_registered() {
        let all = list_conferences();
        let client = reqwest::Client::new();
        for (id, name, field, backend, first) in ADDED_2026_11_30 {
            assert!(all.contains(&(id, name, field)), "missing {}", id);
            let s = get_scraper(id, Duration::from_millis(0)).unwrap();
            assert_eq!(s.id(), id);
            assert_eq!(s.name(), name);
            assert_eq!(s.backend_id(), backend, "{}", id);
            let years = s.fetch_years(&client).await.unwrap();
            assert_eq!(years.first().copied(), Some(first), "{}", id);
            assert_eq!(years.last().copied(), Some(current_year()), "{}", id);
        }
        // CSCW は CHI と同じ分類
        let field_of = |id: &str| all.iter().find(|(c, _, _)| *c == id).map(|(_, _, f)| *f);
        assert_eq!(field_of("cscw"), field_of("chi"));
    }

    #[test]
    fn arxiv_tier_covers_cscw_but_not_software_engineering_journals() {
        // 論文誌は既存の作法 (mnsc・risa・jcybersec) に合わせて arXiv の段に入れない
        assert!(has_arxiv_preprints("cscw"));
        for id in ["tse", "tosem", "emse"] {
            assert!(!has_arxiv_preprints(id), "{}", id);
        }
    }

    #[test]
    fn arxiv_tier_covers_ijcai_and_gamesec_but_not_journals() {
        assert!(has_arxiv_preprints("ijcai"));
        assert!(has_arxiv_preprints("gamesec"));
        assert!(!has_arxiv_preprints("mnsc"));
        assert!(!has_arxiv_preprints("risa"));
        assert!(!has_arxiv_preprints("jcybersec"));
    }

    #[test]
    fn crossref_fallback_is_configured_only_for_the_requested_dblp_venues() {
        let expected = [
            (
                "ccs",
                "proceedings-article:ACM SIGSAC Conference on Computer and Communications Security",
            ),
            (
                "imc",
                "proceedings-article:ACM Internet Measurement Conference",
            ),
            (
                "ase",
                "proceedings-article:International Conference on Automated Software Engineering",
            ),
            (
                "icdm",
                "proceedings-article:International Conference on Data Mining",
            ),
            (
                "acsac",
                "proceedings-article:Annual Computer Security Applications Conference",
            ),
            ("wsc", "proceedings-article:Winter Simulation Conference"),
            (
                "dimva",
                "book-chapter:Detection of Intrusions and Malware, and Vulnerability Assessment",
            ),
            ("icwsm", "issn:2334-0770"),
            ("issta", "issn:2994-970X:ISSTA"),
        ];

        for (id, fallback) in expected {
            let scraper = get_scraper(id, std::time::Duration::ZERO).unwrap();
            assert_eq!(
                scraper.crossref_fallback_for_test().as_deref(),
                Some(fallback),
                "{id}"
            );
        }

        for id in ["sp", "fse", "sigcomm", "jms"] {
            let scraper = get_scraper(id, std::time::Duration::ZERO).unwrap();
            assert_eq!(scraper.crossref_fallback_for_test(), None, "{id}");
        }
    }
}
