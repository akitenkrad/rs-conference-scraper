[English](venues.md) | **日本語**

# 学会と取得元

正式な一覧は `conf-scraper list-conferences` で表示できます．

## 対応している学会

| 分野 | ID | 学会・論文誌 | 年 |
|------|----|-------------|----|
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
| | `iccv` | ICCV | 2013–（隔年） |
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
| | `weis` | WEIS | 2020–2023，2026 |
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
| | `ijcai` | IJCAI | 1969–（2015 年までは隔年） |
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
| | `sng` | Simulation & Gaming（SAGE） | 1976– |
| | `jasag-sng` | シミュレーション&ゲーミング（JASAG） | 1991– |
| **Sociology** | `jms` | J. Math. Sociol. | 1971– |
| **Management** | `mnsc` | Management Science | 1954– |
| **Risk** | `risa` | Risk Analysis | 1981– |
| **Japanese** | `tjsai` | 人工知能学会論文誌 | 1986– |
| | `ipsj-jnl` | 情報処理学会論文誌 | 1960– |
| | `ieice-d` | 電子情報通信学会論文誌D | 1985– |

年の上限は今年です．まだ公開されていない回を指定すると空の年になりますが，失敗としては扱いません．

## 取得元

| 学会・論文誌 | 取得元 | 方式 | アブストラクト |
|-------------|--------|------|---------------|
| ACL，EMNLP，NAACL，COLING，EACL，AACL，LREC，CoNLL，SemEval，SIGDIAL，IJCNLP，WMT | ACL Anthology（GitHub の XML） | XML の解析 | あり |
| NeurIPS | papers.neurips.cc，予備の neurips.cc 一覧 JSON | HTML／JSON の取得（必要なら 2 段階） | あり |
| ICLR | OpenReview API（v1/v2），予備の iclr.cc 一覧 JSON | REST API／JSON の取得 | あり |
| ICML | proceedings.mlr.press，新しい未登録巻は icml.cc 一覧 JSON | HTML／JSON の取得（必要なら 2 段階） | あり |
| CVPR，ICCV | openaccess.thecvf.com | HTML の取得（2 段階） | あり |
| USENIX Security | usenix.org | HTML の取得（10 秒間隔） | あり |
| NDSS | ndss-symposium.org | HTML の取得（2 段階） | あり |
| AAMAS | 2025 年までは ifaamas.org，2026 年からは DBLP | HTML の取得／SPARQL | なし |
| IEEE S&P，DSN，RAID，ESORICS，CNS，SOUPS，GameSec，IJCAI，INFOCOM，SIGCOMM，KDD | DBLP の SPARQL エンドポイント（sparql.dblp.org）．検索 API と XML を予備にする | SPARQL（JSON） | なし |
| CCS，DIMVA，ACSAC，IMC，ICDM，WSC | DBLP．直近の年が正常終了して 0 件なら Crossref | SPARQL／Crossref JSON API（会議録の題） | Crossref では一部あり |
| CHI，CSCW，WWW，AAAI，ICSE，FSE，MSR，ICSME，SANER，ESEM | DBLP の SPARQL エンドポイント．本会議録だけに絞る | SPARQL（JSON） | なし |
| ICWSM，ASE，ISSTA | DBLP の SPARQL エンドポイント．本会議録だけに絞る．直近の年が 0 件なら Crossref | SPARQL／Crossref JSON API（ISSN または会議録の題） | Crossref では一部あり |
| WEIS | 各年の公式サイト（`weis<年>.econinfosec.org`）のプログラムの頁 | HTML の取得 | なし（`enrich` 用に PDF の URL を入れる） |
| CRYPTO，EUROCRYPT，ASIACRYPT | DBLP の SPARQL エンドポイント．アブストラクトは ePrint の OAI-PMH とタイトルで照合 | SPARQL ＋ OAI-PMH | 一部 |
| IACR ePrint | eprint.iacr.org の OAI-PMH（メタデータは CC0） | OAI-PMH の一括取得 | あり |
| JASSS | jasss.org | HTML の取得 | あり |
| J. Math. Sociol.，Simulation & Gaming，Management Science，Risk Analysis，Journal of Cybersecurity，IEEE TSE，ACM TOSEM，EMSE | Crossref REST API（api.crossref.org） | JSON API（ISSN ごとの論文一覧） | 一部 |
| 人工知能学会論文誌，情報処理学会論文誌，電子情報通信学会論文誌D，シミュレーション&ゲーミング | CiNii Research API（cir.nii.ac.jp） | JSON-LD API（ISSN で絞り込み．`CINII_APPID` が必要） | 一部（ライセンスによる） |

アブストラクトが «なし» や «一部» の学会は，[`enrich`](cli.ja.md#enrich) で補えます．

NeurIPS の Creative AI Track は，本会議の論文を neurips.cc の一覧 JSON から取る年も予稿集サイトから取得します．

## 取得元ごとの注意

### DBLP

- **年の決め方**：DBLP の stream（`https://dblp.org/streams/conf/<key>`）と **開催年**（`dblp:yearOfEvent`）で論文を選びます．開催年の無い記録に限り，出版年で選びます．
    - Springer の LNCS の会議録は，開催の翌年に出ることがよくあります（ESORICS 2025 は 2026 年刊）．開催年で引けば，各回が自分の年に収まります．
- **対象**：会議とワークショップの論文（`dblp:Inproceedings`）だけを対象にします（FSE・ISSTA・CSCW の論文誌の論文は例外．後述）．同じ会議録の stream に載るワークショップの論文も，その学会に含めます．
- **予備の取得元**：SPARQL エンドポイントで失敗したら，DBLP の検索 API，続いて XML の会議録を試します．
    - これらは HTML 向けのサービスなので，ボットの確認画面を返すことがあります．その場合，同期はその年を取り残しとして報告します．
- **著者名**：DBLP の同名識別子が付いたまま入ります（例：`Ting Chen 0002`）．
- **同じタイトルの扱い**：論文の ID はタイトルから作ります．そのため，同じタイトルの記録が DBLP に 2 つあると，1 件にまとまります．
- **本会議録だけに絞る学会**：CHI，CSCW，WWW，ICWSM，AAAI は，会議録の記録 `conf/<key>/<年>` に収録された論文だけを残します．CHI の Extended Abstracts や WWW の Companion などの併催の巻は除きます．
    - 検索 API と XML ではこの絞り込みができないので，これらの学会では予備の取得元を使いません．
- **分冊の本会議録**：本会議録が番号付きの巻（`conf/<key>/<年>-1`，`-2`，…）に分かれている年（ICSE 2015，AAAI 1986 など）も，本会議録として扱います．
- **ソフトウェア工学の会議の追加規則**：ICSE は Software Engineering in Society トラック（`conf/icse/<年>seis`，2017 年〜）も含めます．companion・NIER・ワークショップの巻は含めません．
    - SANER の stream は `conf/saner` ですが，2015〜2024 年の会議録の記録は `conf/wcre/<年>` にあるので，両方のキーを受け付けます．FSE も，1997・1999 年の ESEC との合同開催の会議録が `conf/esec/<年>` にあるので，そのキーを受け付けます．
- **PACMSE に載る会議**：FSE（2024 年から）と ISSTA（2025 年から）は PACMSE 誌に載ります．これらは論文誌の論文（`dblp:Article`）で，`journals/pacmse` と会議の stream の両方を持ちます．会議録の巻の条件を課さずに含め，開催年が無いので出版年で選びます．`conf/sigsoft/2024c` などの companion の巻は含めません．
- **CSCW は 2017 年から PACM HCI 誌**：2017 年からの論文は PACM HCI 誌（`journals/pacmhci`）に載るので，`conf/cscw` の stream も持つ論文誌の論文として取り，**出版年**で選びます（CHI PLAY・GROUP など同誌に載る別の会議の号は入りません）．2016 年までは本会議録 `conf/cscw/<年>` を使い，companion の巻（`conf/cscw/<年>c`）は含めません．
- **IJCAI は絞り込まない**：IJCAI-99 の本会議録の記録が `conf/ijcai/1999` ではなく `conf/ijcai/99` なので，絞り込むとその年が空になります．
    - そのため，IJCAI の stream に載る小さなワークショップの巻（ある年で 8〜35 件．2019・2024・2025 年など）も含まれます．

### Crossref

- **選び方**：`/journals/{ISSN}/works` から，出版日（`from-pub-date`／`until-pub-date` でその年の 1 年間）と `type:journal-article` で絞って取ります．`next-cursor` をたどって 1,000 件ずつ取ります．API キーや連絡先は送りません．
    - 印刷版と電子版の ISSN を両方持つ誌は，それぞれの ISSN で引き，DOI（大文字小文字を区別しない）で重複を除きます．
- **年の決め方**：`published`，無ければ `published-print`，さらに無ければ `published-online` の年を使います．問い合わせた年と違う年の論文は，その年の一覧に任せます．
- **対象**：`journal-article` はすべて残します．論文として登録された正誤表・訂正・社説も入ります．
- **タイトルと著者名**：`<i>` などの書式タグを除き，実体参照（`&amp;` など）を戻し，改行を含む連続した空白を 1 つにまとめます．アブストラクトは JATS から平文にします．無いものは `enrich` で補います．
- **重複の扱い**：`sync` は，同じ学会に同じ DOI の URL（`https://doi.org/…`．大文字小文字を区別しない）の論文が既にあれば，年を問わず保存しません．以前 OpenAlex から別の表記のタイトルで保存した論文が二重に入らないようにするためです．DOI の URL を持たない論文は，従来どおりタイトルだけで判断します．
- **同時要求**：複数の誌を並行して同期しても，Crossref への要求はプロセス全体で 1 本ずつにします．API キーなしの公開プールは同時接続をごく少数しか許さないためです．
- 2026 年 12 月までは OpenAlex から取っていましたが，API キーなしの 1 日の無料枠が同期の途中で尽きるため，Crossref に切り替えました．

### WEIS

- **取得方法**：WEIS は DBLP に 2015 年までしか無く，予稿集も出さないので，各年の公式サイトのプログラムの頁から題名・著者・PDF のリンクを取ります．
    - アブストラクトは頁に無いので，`enrich` が PDF から補います．
- **取れない年**：2024・2025 年のサイトは閉じていて（econinfosec.org に転送され，Wayback Machine にも無い），取れません．

### IACR ePrint

- **取得方法**：アーカイブ全体を，1 回の実行につき 1 度だけ OAI-PMH で取ります（`ListRecords`．500 件ずつ，60 回ほどの問い合わせ）．
    - サイトの robots.txt は，このメタデータを CC0 で提供すると明記しています．PDF は取りません．
- **年の決め方**：年は論文番号から決めます（`2025/1234` なら 2025 年）．
    - OAI-PMH の日付による絞り込みは «最終更新日» に対するもので，論文の年ではありません．そのため使いません．
- **取り下げとカテゴリ**：取り下げられた論文（`status="deleted"`）は除きます．カテゴリは `dc:subject` から取ります．

### CRYPTO，EUROCRYPT，ASIACRYPT

- **アブストラクトの補い方**：論文は DBLP から取ります．アブストラクトは，正規化したタイトル（小文字にして英字と数字だけを残す）が ePrint の論文と一致したときに，そこから付けます．
    - 近年の論文は 83〜91% にアブストラクトが付きます．ePrint が始まった 1996 年より前の論文には，ほぼ付きません．
- **ePrint を取れなかったとき**：アブストラクト無しのまま保存せず，その年を失敗にします．次の `--incremental` で埋まります．
- **CryptoDB は使いません**：iacr.org の robots.txt が `/cryptodb/data` を禁止しているためです．

### OpenReview（ICLR）

- OpenReview の認証情報は任意です．ログインした問い合わせを使うには，`OPENREVIEW_TOKEN`，または `OPENREVIEW_USERNAME` と `OPENREVIEW_PASSWORD` を設定します（[CLI リファレンス](cli.ja.md#環境変数)）．OpenReview から取得できなければ，ICLR は iclr.cc の論文一覧を予備の取得元として使います．2026 年 10 月から，OpenReview は匿名の API 利用者にブラウザの確認を求めるようになりました．ログインした問い合わせには求めません．
- 区分（`oral`，`spotlight`，`poster`）は各論文の venue の文字列から取るので，ICLR では `filter --tags oral` が使えます．

### CiNii Research

- `CINII_APPID` が必要です．
- 記録の `abstractLicenseFlag` が `"allow"` でなければ，アブストラクトを捨てます．

## アクセスの方針

`conf-scraper` は，各取得元が機械的な取得のために用意している窓口を使い，その制限を守ります．

- 同じ取得元への問い合わせは `--interval` の間隔をあけます．
- `Retry-After` に従います．
- robots.txt の制限に従います．
- ボットの確認画面（Cloudflare，Anubis）は報告するだけで，すり抜けません．
