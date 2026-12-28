**English** | [日本語](venues.ja.md)

# Venues and data sources

`conf-scraper list-conferences` prints the authoritative list.

## Supported venues

| Field | ID | Venue | Years |
|-------|----|-------|-------|
| **NLP** | `acl` | ACL | 2002– |
| | `emnlp` | EMNLP | 2002– |
| | `naacl` | NAACL | 2003– |
| | `coling` | COLING | 2002– |
| | `eacl` | EACL | 2003– |
| | `aacl` | AACL | 2020– |
| | `lrec` | LREC | 2002– |
| | `conll` | CoNLL | 2002– |
| | `semeval` | SemEval | 2007– |
| | `sigdial` | SIGDIAL | 2003– |
| | `ijcnlp` | IJCNLP | 2005– |
| | `wmt` | WMT | 2006– |
| **ML** | `neurips` | NeurIPS | 1987– |
| | `iclr` | ICLR | 2018– |
| | `icml` | ICML | 2018– |
| **CV** | `cvpr` | CVPR | 2013– |
| | `iccv` | ICCV | 2013– (biennial) |
| **Security** | `usenix-security` | USENIX Security | 2014– |
| | `ndss` | NDSS | 2014– |
| | `sp` | IEEE S&P | 1981– |
| | `ccs` | CCS | 1994– |
| | `dsn` | IEEE/IFIP DSN | 2000– |
| | `raid` | RAID | 1998– |
| | `esorics` | ESORICS | 1990– |
| | `dimva` | DIMVA | 2004– |
| | `acsac` | ACSAC | 1985– |
| | `cns` | IEEE CNS | 2013– |
| | `soups` | SOUPS | 2005– |
| | `weis` | WEIS | 2020–2023, 2026 |
| | `gamesec` | GameSec | 2010– |
| | `jcybersec` | Journal of Cybersecurity | 2015– |
| **Cryptography** | `crypto` | CRYPTO | 1981– |
| | `eurocrypt` | EUROCRYPT | 1985– |
| | `asiacrypt` | ASIACRYPT | 1991– |
| | `eprint` | IACR ePrint | 1996– |
| **Networking** | `sigcomm` | ACM SIGCOMM | 1988– |
| | `infocom` | IEEE INFOCOM | 1982– |
| | `imc` | IMC | 2001– |
| **Data Mining** | `kdd` | KDD | 1995– |
| | `icdm` | IEEE ICDM | 2001– |
| **Multi-Agent** | `aamas` | AAMAS | 2013– |
| **AI** | `aaai` | AAAI | 1980– |
| | `ijcai` | IJCAI | 1969– (biennial until 2015) |
| **HCI** | `chi` | CHI | 1982– |
| | `cscw` | CSCW | 1986– |
| **Software Engineering** | `icse` | ICSE | 1976– |
| | `fse` | ESEC/FSE (FSE) | 1993– |
| | `ase` | ASE | 1991– |
| | `issta` | ISSTA | 1989– |
| | `msr` | MSR | 2004– |
| | `icsme` | ICSME (ICSM) | 1988– |
| | `saner` | SANER | 2015– |
| | `esem` | ESEM | 2007– |
| | `tse` | IEEE TSE | 1975– |
| | `tosem` | ACM TOSEM | 1992– |
| | `emse` | Empirical Software Engineering (EMSE) | 1996– |
| **Web** | `www` | The Web Conference (WWW) | 1994– |
| | `icwsm` | ICWSM | 2007– |
| **Simulation** | `jasss` | JASSS | 1998– |
| | `wsc` | WSC | 1968– |
| | `sng` | Simulation & Gaming (SAGE) | 1976– |
| | `jasag-sng` | シミュレーション&ゲーミング (JASAG) | 1991– |
| **Sociology** | `jms` | J. Math. Sociol. | 1971– |
| **Management** | `mnsc` | Management Science | 1954– |
| **Risk** | `risa` | Risk Analysis | 1981– |
| **Japanese** | `tjsai` | 人工知能学会論文誌 | 1986– |
| | `ipsj-jnl` | 情報処理学会論文誌 | 1960– |
| | `ieice-d` | 電子情報通信学会論文誌D | 1985– |

Years run up to the current year. Asking for an edition that has not been published yet returns an empty year, which is not treated as a failure.

## Data sources

| Venues | Source | Method | Abstracts |
|--------|--------|--------|-----------|
| ACL, EMNLP, NAACL, COLING, EACL, AACL, LREC, CoNLL, SemEval, SIGDIAL, IJCNLP, WMT | ACL Anthology (GitHub XML) | XML parse | Yes |
| NeurIPS | papers.neurips.cc; neurips.cc JSON fallback | HTML/JSON scrape (2-pass when needed) | Yes |
| ICLR | OpenReview API (v1/v2); iclr.cc JSON fallback | REST API / JSON scrape | Yes |
| ICML | proceedings.mlr.press; icml.cc JSON for new unregistered volumes | HTML/JSON scrape (2-pass when needed) | Yes |
| CVPR, ICCV | openaccess.thecvf.com | HTML scrape (2-pass) | Yes |
| USENIX Security | usenix.org | HTML scrape (10 s crawl delay) | Yes |
| NDSS | ndss-symposium.org | HTML scrape (2-pass) | Yes |
| AAMAS | ifaamas.org through 2025; DBLP from 2026 | HTML scrape / SPARQL | No |
| IEEE S&P, DSN, RAID, ESORICS, CNS, SOUPS, GameSec, IJCAI, INFOCOM, SIGCOMM, KDD | DBLP SPARQL endpoint (sparql.dblp.org); Search API and XML as fallbacks | SPARQL (JSON results) | No |
| CCS, DIMVA, ACSAC, IMC, ICDM, WSC | DBLP; Crossref when a recent year succeeds with zero DBLP papers | SPARQL / Crossref JSON API (proceedings title) | Partial on Crossref |
| CHI, CSCW, WWW, AAAI, ICSE, FSE, MSR, ICSME, SANER, ESEM | DBLP SPARQL endpoint, main proceedings only | SPARQL (JSON results) | No |
| ICWSM, ASE, ISSTA | DBLP SPARQL endpoint, main proceedings only; Crossref when a recent year has zero DBLP papers | SPARQL / Crossref JSON API (ISSN or proceedings title) | Partial on Crossref |
| WEIS | Program page of each year's site (`weis<year>.econinfosec.org`) | HTML scrape | No (PDF URLs for `enrich`) |
| CRYPTO, EUROCRYPT, ASIACRYPT | DBLP SPARQL endpoint; abstracts from the ePrint OAI-PMH feed, matched by title | SPARQL + OAI-PMH | Partial |
| IACR ePrint | eprint.iacr.org OAI-PMH (CC0 metadata) | OAI-PMH bulk harvest | Yes |
| JASSS | jasss.org | HTML scrape | Yes |
| J. Math. Sociol., Simulation & Gaming, Management Science, Risk Analysis, Journal of Cybersecurity, IEEE TSE, ACM TOSEM, EMSE | Crossref REST API (api.crossref.org) | JSON API (per-ISSN works) | Partial |
| TJSAI, IPSJ-JNL, IEICE-D, JASAG SG | CiNii Research API (cir.nii.ac.jp) | JSON-LD API (ISSN filter, requires `CINII_APPID`) | Partial (license-gated) |

Venues marked **No** or **Partial** can be completed with [`enrich`](cli.md#enrich).

NeurIPS Creative AI Track papers are taken from the proceedings site, including years when the main conference papers come from the neurips.cc JSON fallback.

## Notes per source

### DBLP

- Papers are selected by DBLP stream (`https://dblp.org/streams/conf/<key>`) and **event year** (`dblp:yearOfEvent`), falling back to the publication year only for records without an event year. Springer LNCS proceedings often appear the year after the conference (ESORICS 2025 was published in 2026); keying by event year keeps each edition under its own year.
- Only conference and workshop papers (`dblp:Inproceedings`) are included, except for the journal articles of FSE, ISSTA and CSCW (below). Workshop papers published in the same proceedings stream are part of the venue.
- If the SPARQL endpoint fails, the DBLP Search API and then the XML proceedings export are tried. These HTML-facing services may answer with a bot-challenge page; the sync then reports the year as incomplete.
- Author names keep DBLP's disambiguation suffix (e.g. `Ting Chen 0002`).
- Two DBLP records with the same title collapse into one paper, because paper IDs are derived from titles.
- CHI, CSCW, WWW, ICWSM and AAAI are restricted to the main proceedings: only papers that are part of the proceedings record `conf/<key>/<year>` are kept, which drops companion volumes such as CHI Extended Abstracts or the WWW Companion. The Search API and XML fallbacks cannot apply this restriction, so they are not used for these venues.
- Main proceedings split into numbered volumes (`conf/<key>/<year>-1`, `-2`, …, e.g. ICSE 2015 and AAAI 1986) count as the main proceedings.
- The software engineering venues need a few extra rules. ICSE also keeps the Software Engineering in Society track (`conf/icse/<year>seis`, 2017–), but not the companion, NIER or workshop volumes. SANER's stream is `conf/saner`, but its 2015–2024 proceedings records are `conf/wcre/<year>`, so both keys are accepted. FSE's 1997 and 1999 joint ESEC/FSE proceedings are recorded as `conf/esec/<year>`, so FSE accepts that key as well.
- FSE (from 2024) and ISSTA (from 2025) are published in the journal PACMSE. Their papers are journal articles (`dblp:Article`) that carry both the `journals/pacmse` stream and the conference stream; they are included without the proceedings-volume check and are keyed by publication year, since they have no event year. Companion volumes such as `conf/sigsoft/2024c` are not included.
- CSCW papers from 2017 on are published in the journal PACM HCI (`journals/pacmhci`), so they are fetched as journal articles that also carry the `conf/cscw` stream (which leaves out the PACM HCI issues of other conferences such as CHI PLAY and GROUP) and keyed by **publication year**. Up to 2016 the main proceedings `conf/cscw/<year>` are used; companion volumes (`conf/cscw/<year>c`) are not included.
- IJCAI is not restricted to the main proceedings, because the IJCAI-99 proceedings record is `conf/ijcai/99` rather than `conf/ijcai/1999` and that year would come back empty. Small workshop volumes in the IJCAI stream (8–35 papers in the years that have one, e.g. 2019, 2024 and 2025) are therefore included.

### Crossref

- Works are listed from `/journals/{ISSN}/works`, filtered by publication date (`from-pub-date` / `until-pub-date` for the whole year) and `type:journal-article`, following `next-cursor` 1,000 records at a time. No API key or contact address is sent.
- Journals with both a print and an electronic ISSN are queried with each ISSN, and duplicates are removed by DOI (case-insensitive).
- The year is taken from `published`, then `published-print`, then `published-online`. A work dated in another year than the one queried is left to that year's listing.
- Every `journal-article` is kept, so errata, corrections and editorials registered as journal articles are included.
- Titles and author names are normalized: inline markup such as `<i>` is removed, HTML entities (`&amp;`) are decoded and runs of whitespace, including line breaks, become one space. Abstracts are converted from JATS to plain text; works without one are left for `enrich`.
- `sync` does not store a paper whose DOI URL (`https://doi.org/…`, compared case-insensitively) is already cached for the same venue in any year, so papers fetched earlier from OpenAlex under a differently written title are not stored twice. Papers without a DOI URL are matched by title only.
- Crossref requests are made one at a time across the whole process, even when several journals are synced in parallel, because the anonymous pool allows very few concurrent connections.
- Until December 2026 these journals were fetched from OpenAlex, whose anonymous daily quota ran out in the middle of a sync.

### WEIS

- WEIS is in DBLP only up to 2015 and publishes no proceedings, so titles, authors and PDF links are read from each year's program page. Abstracts are not on the page; `enrich` fills them from the PDF.
- The 2024 and 2025 sites are offline (redirected to econinfosec.org and not in the Wayback Machine), so those years are not available.

### IACR ePrint

- The whole archive is harvested once per run through OAI-PMH (`ListRecords`, about 60 requests of 500 records). The site's robots.txt offers this metadata under CC0; PDFs are not downloaded.
- The year is taken from the paper number (`2025/1234` → 2025). OAI-PMH date filters refer to the last modification, not the paper's year, so they are not used.
- Withdrawn papers (`status="deleted"`) are excluded. Categories come from `dc:subject`.

### CRYPTO, EUROCRYPT, ASIACRYPT

- Papers come from DBLP. Abstracts are taken from the ePrint harvest when the normalized title (lowercase, letters and digits only) matches. In recent years 83–91% of papers get an abstract; papers from before ePrint started (1996) generally have none.
- If the ePrint harvest is unavailable, the year fails instead of being stored without abstracts, so the next `--incremental` run fills it in.
- The CryptoDB API on iacr.org is not used: iacr.org's robots.txt disallows `/cryptodb/data`.

### OpenReview (ICLR)

- OpenReview credentials are optional: set `OPENREVIEW_TOKEN`, or `OPENREVIEW_USERNAME` and `OPENREVIEW_PASSWORD` (see [CLI reference](cli.md#environment-variables)) to use signed-in requests. If OpenReview cannot be read, ICLR falls back to the paper listing on iclr.cc. Since October 2026, OpenReview asks anonymous API clients for a browser check; signed-in requests are not challenged.
- The category (`oral`, `spotlight`, `poster`) comes from each paper's venue string, so `filter --tags oral` works for ICLR.

### CiNii Research

- Requires `CINII_APPID`.
- Abstracts are dropped when the record's `abstractLicenseFlag` is not `"allow"`.

## Access policy

`conf-scraper` uses the interfaces each publisher offers for machine access and respects their limits: requests to one source are spaced by `--interval`, `Retry-After` is honored, and robots.txt restrictions are followed. Bot-challenge pages (Cloudflare, Anubis) are reported and never bypassed.
