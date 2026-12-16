> **Dokument historyczny.** To jest oryginalny plan z 15 grudnia 2026, zachowany
> w takiej formie, w jakiej powstał. Pomiary z `bench/RESULTS.md` obaliły jedno
> z jego kluczowych założeń: teza, że "mechanizm po stronie MySQL jest prostszy
> niż w PostgreSQL", jest **nieprawdziwa**. Statystyki wstrzykuje się w MySQL
> łatwiej, ale optymalizator nie potrafi z nich skorzystać przy zakresach na
> indeksie. Sekcja 6 planu (promocja: Show HN, Reddit, newslettery) nie została
> wykonana i czeka na decyzję autora.
>
> Zrealizowane: fazy 0-5 oraz publikacja repozytorium. Aktualny stan opisuje
> [`ROADMAP.md`](../ROADMAP.md).

# Plan realizacji: Stats-Injected Query Plan Guard (A → Z)

Stan na: 2026-12-15. Repo: pusty szkielet Rust (`sl_inject`, "Hello, world"), brak commitów, brak remote.
Konto GitHub (gh CLI): `mysma-9403`. Lokalnie: Rust 1.99, Docker 29 (daemon wyłączony), psql 14, klient MariaDB 11.7.

---

## 0. Weryfikacja założeń z dokumentu pomysłu (co się zmieniło)

Dokument twierdzi, że "poza bytedance/videx na GitHubie brakuje" takiego narzędzia. **To już nieaktualne.**
Po tym jak PostgreSQL 18 (wrzesień 2025) dostał `pg_dump --statistics-only` oraz `pg_restore_relation_stats()` /
`pg_restore_attribute_stats()`, a Simon Willison i boringsql.com opisali "production query plans without
production data" (marzec 2026), powstała fala narzędzi:

| Projekt | Język | Bazy | Stars | Utworzony | Uwagi |
|---|---|---|---|---|---|
| boringSQL/regresql | Go | PostgreSQL | 394 | 2025-10 | dojrzały, `--stats` + własne rozszerzenie `pg_regresql`, GitHub annotations, BSD-2 |
| raunaksahahere/planTwin | Go + C ext | PostgreSQL 18 | 0 | 2026-11 | v1.0, Action na Marketplace, SARIF, canonical plan shapes |
| shbhro/pgshape | TypeScript | PostgreSQL 16-18 | 0 | 2026-12 | anonimizacja MCV, HypoPG do sugerowania indeksów, sticky PR comment |
| vijaykhv/postgres-plan-regression-gate | Python | PostgreSQL | 0 | 2026-12 | tylko diff kosztów/kształtu |
| nripankadas07/plan-regression | Python | PostgreSQL | 0 | 2026-10 | tylko diff EXPLAIN JSON |
| bytedance/videx | Python + plugin C++ | MySQL/MariaDB | 156 | 2025-03 | ciężki (plugin + serwer HTTP), wirtualne indeksy, nie CI |

Wnioski, które przebudowują pozycjonowanie:

1. **PostgreSQL-only = piąte takie narzędzie.** Samo "PG + diff planów + Action" nie wystarczy, żeby się wyróżnić.
2. **MySQL / MariaDB to realna, pusta nisza.** Żaden z powyższych nie wspiera MySQL. VIDEX jest badawczy i ciężki.
   Mechanizm po stronie MySQL jest przy tym *prostszy* niż w PG (optymalizator ufa `mysql.innodb_table_stats` /
   `mysql.innodb_index_stats` bez sprawdzania rozmiaru pliku).
3. **Pułapka techniczna w PG, którą każdy konkurent rozwiązał rozszerzeniem C:** planista w `estimate_rel_size()`
   czyta faktyczną liczbę stron z dysku i skaluje `reltuples` proporcjonalnie. Pusta tabela = 0 stron = 0 wierszy,
   niezależnie od wstrzykniętych statystyk. RegreSQL (`pg_regresql`), PlanTwin (`ext/plantwin`) i pgshape (patch
   do HypoPG) wstrzykują hook `get_relation_info_hook`, który podmienia `rel->pages`/`rel->tuples` na wartości
   z `pg_class`. Hasło "single binary, zero rozszerzeń" jest dla PostgreSQL **nieprawdziwe** bez tego hooka
   (albo bez brudnej alokacji pustych stron, której nie polecam, patrz Ryzyka).
4. **Statystyki rozszerzone (`CREATE STATISTICS`) nie są przenoszone w PG 18**, `pg_restore_extended_stats()`
   zapowiedziane na PG 19. Trzeba to uczciwie dokumentować.
5. **Ryzyko PII jest realne:** `most_common_vals` i `histogram_bounds` dla kolumn tekstowych zawierają prawdziwe
   wartości (e-maile, nazwiska). "Zero PII" wymaga warstwy redakcji, a nie tylko "nie kopiujemy wierszy".

### Nowe pozycjonowanie (rekomendacja)

> **Jedno statyczne narzędzie (Rust) dla PostgreSQL *i* MySQL/MariaDB: eksport statystyk bez PII z produkcji,
> wstrzyknięcie do pustej bazy w CI, deterministyczny diff planów i bramka w PR.**

Wyróżniki do komunikowania od pierwszego dnia:
- jedyne narzędzie z MySQL/MariaDB (InnoDB persistent stats + histogramy `USING DATA` w MySQL ≥ 8.0.31,
  EITS `mysql.table_stats/column_stats/index_stats` w MariaDB);
- jeden binarny plik na Linux/macOS/Windows, instalacja `curl | sh`, `brew`, `cargo install`;
- wbudowana, konfigurowalna redakcja wartości w histogramach (keep / rank-preserving tokens / drop);
- mierzalna wierność planów: opublikowany benchmark "% zgodnych kształtów planów" (pagila dla PG, sakila dla MySQL);
- eksport działa z produkcji PG 14–17 (klient pg_dump 18 / własne zapytania do `pg_stats`), shadow zawsze PG 18.

---

## 1. Decyzje do podjęcia na starcie (z rekomendacjami)

| Decyzja | Rekomendacja | Dlaczego |
|---|---|---|
| Nazwa | **`phantomrows`** (alternatywy: `planfence`, `statshift`, `ghoststats`) | wolna na crates.io; 0 repozytoriów o tej nazwie na GitHubie; opisuje mechanizm ("plany z widmowych wierszy") |
| Licencja | Apache-2.0 | zgodna z open-core, ochrona patentowa, standard u konkurencji |
| Sign-off | DCO (bez CLA) | niski próg wejścia, a nadal czysty stan IP pod przyszłą komercjalizację |
| Konto | osobiste `mysma-9403` na start, przeniesienie do org przy pierwszym współtwórcy | transfer repo zachowuje gwiazdki i redirecty |
| Repo | jedno repo: CLI + `action.yml` w katalogu głównym + `ext/` + `docker/` | Marketplace wymaga `action.yml` w root; jedna osoba, jedno miejsce |
| Zakres v0.1.0 | PostgreSQL **i** MySQL w jednym wydaniu | launch jako "PG-only" to utrata jedynego wyróżnika |
| Gałąź główna | `main` (obecna `master` bez commitów, zmienić przed pierwszym commitem) | konwencja GitHub |
| Rozszerzenie PG | tak, ~80-100 linii C w `ext/phantomrows/`, dostarczane jako obraz `ghcr.io/<user>/phantomrows-postgres:18` | bez tego koszty i liczności są bezużyteczne; CLI wykrywa brak hooka i ostrzega ("scaled mode") |

Nazwy sprawdzone 2026-12-15 (crates.io wolne wszystkie): planguard, planshift, statshift, planproof, phantomrows,
ghoststats, plancheck, planwatch, costguard, planlens, rowghost, statsmith, planfence. Kolizje nazw repo na GitHubie:
phantomrows 0, ghoststats 1, planfence 1, statshift 3, planshift 5, planproof 5, planguard 3 (inne domeny).

---

## 2. Architektura docelowa

### Komendy CLI

```
phantomrows export   --url <prod-ro-url> --out stats.json [--redact text=tokens,enum=keep] [--schema public]
phantomrows inject   --url <shadow-url>  --stats stats.json [--lock]      # PG: pg_restore_*_stats; MySQL: UPDATE mysql.innodb_* + FLUSH TABLES
phantomrows explain  --url <shadow-url>  --queries ./sql/ --out plans.json
phantomrows diff     --base plans-main.json --head plans-pr.json [--format terminal|json|markdown|github]
phantomrows check    --url <shadow-url> --stats stats.json --queries ./sql --baseline .phantomrows/baseline.json
                     [--max-cost-ratio 2.0] [--fail-on seqscan-large,index-lost,cost] [--format github]
phantomrows baseline --update            # zapis kształtów planów z main do repo
phantomrows doctor                       # PG18? hook załadowany? autovacuum off? innodb_stats_auto_recalc off?
```

### Moduły (crate `phantomrows`, workspace)

```
crates/
  phantomrows-core/     format stats.json (schema v1), redakcja, model planu, fingerprint, diff, reguły bramki
  phantomrows-pg/       eksport z pg_class/pg_stats/pg_statistic, inject przez pg_restore_*_stats, EXPLAIN (FORMAT JSON)
  phantomrows-mysql/    eksport z innodb_table_stats/innodb_index_stats/information_schema.COLUMN_STATISTICS,
                        inject UPDATE + FLUSH TABLES + ANALYZE ... UPDATE HISTOGRAM ... USING DATA, EXPLAIN FORMAT=JSON
  phantomrows-mariadb/  (lub feature w -mysql) EITS: mysql.table_stats/column_stats/index_stats, use_stat_tables
  phantomrows-cli/      clap, formaty wyjścia, kod wyjścia, GitHub annotations
ext/phantomrows/        rozszerzenie C (get_relation_info_hook) + testy pg_regress
docker/                 Dockerfile shadow-postgres:18 (postgres + ext, autovacuum=off), shadow-mysql:8.4, shadow-mariadb:11
action.yml              composite action: pobiera binarkę z Release, uruchamia check, wystawia sticky comment
bench/                  pagila/sakila: ładowanie "produkcji", eksport, inject, pomiar % zgodnych planów
docs/                   mdBook: quickstart PG, quickstart MySQL, format stats, redakcja/PII, reguły, FAQ
```

### Stos Rust

clap (derive), tokio, tokio-postgres, mysql_async (MySQL + MariaDB), serde/serde_json, similar (diff tekstowy),
comfy-table + owo-colors (terminal), anyhow + thiserror, tracing, testcontainers (testy integracyjne na prawdziwych
obrazach), insta (snapshoty raportów), cargo-dist (wydania), mdBook (docs), vhs (GIF do README).

### Model planu i reguły bramki (deterministyczne, bez czasów wykonania)

- Fingerprint kształtu: drzewo (typ węzła, relacja, indeks, typ joina, strategia agregacji), bez kosztów.
- Reguły: `index-lost` (indeks był, nie ma), `seqscan-large` (Seq Scan / ALL na tabeli o reltuples > próg),
  `cost-ratio` (total cost head/base > 2.0), `rows-ratio` (estymata wierszy zmieniona > 10x), `plan-shape-changed`
  (ostrzeżenie), `new-query-seqscan-large` (nowe zapytanie bez baseline).
- Zapytania parametryzowane: `-- phantomrows: params = [...]` w pliku SQL lub `PREPARE` + `plan_cache_mode=force_generic_plan`.

### Format `stats.json` (v1) i redakcja

- Koperta niezależna od silnika: `{ "format": "phantomrows/v1", "engine": "postgres|mysql|mariadb", "server_version",
  "exported_at", "redaction": {...}, "relations": [...] }`.
- Tryby redakcji per typ kolumny: `keep` (liczby, daty, enumy, kolumny z allowlisty), `tokens` (teksty: deterministyczne
  tokeny zachowujące porządek sortowania, więc histogram nadal działa), `drop` (json/jsonb/bytea/wektory).
- Uczciwa dokumentacja kompromisu: po tokenizacji `WHERE email = 'x@y'` nie trafi w MCV, selektywność spadnie do
  "nieznanej wartości". Dlatego allowlista dla kolumn o niskiej kardynalności (status, type).

---

## 3. Fazy, zadania, definicja ukończenia

Szacunki przy pracy ~15-20 h/tydzień. Łącznie ok. 9-10 tygodni do publicznego launchu.

### Faza 0 — Fundament i spike techniczny (tydzień 1: 15-22 gru 2026)

Środowisko:
- [ ] uruchomić Docker Desktop; `brew install libpq` lub `postgresql@18` (potrzebny klient pg_dump 18 do porównań);
- [ ] zmienić nazwę pakietu z `sl_inject` na wybraną, przejść na workspace, `git branch -M main`;
- [ ] `gh repo create <nazwa> --public --license apache-2.0`, pierwszy commit: README (one-liner + "WIP"), LICENSE,
  `.gitignore`, `rust-toolchain.toml`, CI (`cargo fmt --check`, `clippy -D warnings`, `cargo test`);
- [ ] usunąć z repo plik `Pomysł Open Source - ...md` (albo przenieść do `docs/research/` po polsku, ale lepiej nie publikować
  pozostałych 4 pomysłów).

Spike (cel: dowód, że cała ścieżka działa, zanim napiszesz CLI):
- [ ] PG: kontener `postgres:18`, załaduj pagila jako "prod", `pg_dump --statistics-only`, pusty shadow ze schematem,
  restore stats, `EXPLAIN` 10 zapytań z i bez hooka. Zapisz różnice (to będzie sekcja "Why the extension" w docs).
- [ ] Napisz rozszerzenie C z `get_relation_info_hook` (wzór: pgshape `docker/hypopg-shadow-stats.patch`, RegreSQL
  `pg_regresql`), zbuduj obraz `shadow-postgres:18` z `autovacuum=off`, `shared_preload_libraries`.
- [ ] MySQL 8.4: sakila jako "prod"; odczyt `innodb_table_stats`/`innodb_index_stats`/`information_schema.COLUMN_STATISTICS`;
  pusty shadow z `innodb_stats_auto_recalc=OFF`, `UPDATE mysql.innodb_*`, `FLUSH TABLES`, `ANALYZE TABLE ... UPDATE
  HISTOGRAM ON col USING DATA '<json>'`; porównaj `EXPLAIN FORMAT=JSON`.
- [ ] MariaDB 11: to samo przez `mysql.table_stats/column_stats/index_stats`, `use_stat_tables=preferably`, histogram `JSON_HB`.
- [ ] Zmierz: ile z 10 zapytań na silnik ma identyczny kształt planu. Zapisz wynik w `bench/RESULTS.md`.

DoD: notatka techniczna `docs/research/spike.md` z wynikami i komendami; działający obraz shadow-postgres; decyzja
"idziemy" podjęta na podstawie liczb, nie nadziei.

### Faza 1 — Rdzeń: PostgreSQL end-to-end (tygodnie 2-4: do 12 sty 2027)

- [ ] `phantomrows-core`: format stats v1, model planu PG, fingerprint, diff, reguły, raport terminal/JSON/Markdown.
- [ ] `phantomrows-pg`: `export` (własne zapytania do `pg_class`, `pg_stats`, `pg_statistic`, indeksy, partycje;
  działa na PG 14+ z rolą read-only bez dostępu do danych tabel), `inject` (`pg_restore_relation_stats`,
  `pg_restore_attribute_stats`, `ALTER TABLE ... SET (autovacuum_enabled=false)` jako pas bezpieczeństwa),
  `explain` (`EXPLAIN (FORMAT JSON, COSTS, VERBOSE)`), `doctor`.
- [ ] Redakcja: trzy tryby + allowlista + raport "co zostało zredagowane".
- [ ] Testy: unit w core (insta snapshots raportów), integracyjne z testcontainers na `postgres:18` (export → inject →
  explain → diff), test "regresja wykryta": migracja usuwająca indeks musi zapalić `index-lost`.
- [ ] Przykład `examples/postgres-demo/` z Makefile: jedno polecenie pokazuje czerwony wynik.

DoD: `phantomrows check` działa lokalnie przeciw shadow-postgres:18 na pagila; CI zielone; README opisuje PG quickstart.

### Faza 2 — MySQL i MariaDB (tygodnie 5-6: do 26 sty 2027)

- [ ] `phantomrows-mysql`: export z `mysql.innodb_table_stats`, `mysql.innodb_index_stats`, `COLUMN_STATISTICS`
  (histogramy JSON), inject (UPDATE + `FLUSH TABLES`, `UPDATE HISTOGRAM ... USING DATA`), `doctor` sprawdza
  `innodb_stats_persistent=ON`, `innodb_stats_auto_recalc=OFF`, wersję ≥ 8.0.31 dla histogramów.
- [ ] MariaDB: EITS (`mysql.table_stats/column_stats/index_stats`), `use_stat_tables`, `optimizer_use_condition_selectivity`.
- [ ] Model planu MySQL (`EXPLAIN FORMAT=JSON`): `access_type: ALL` ≈ Seq Scan, `key`, `rows_examined_per_scan`,
  `query_cost`; mapowanie na te same reguły co PG.
- [ ] Testy integracyjne na `mysql:8.4` i `mariadb:11`; przykład `examples/mysql-demo/` na sakila.

DoD: te same komendy i ten sam raport działają dla trzech silników; dokument "Supported engines & versions".

### Faza 3 — GitHub Action i komentarz w PR (tydzień 7: do 2 lut 2027)

- [ ] `action.yml` (composite): input `engine`, `shadow-url`, `stats-file`, `queries`, `baseline`, `fail-on`,
  `comment: true`; pobiera binarkę z Release po `version`, uruchamia `check --format github` (adnotacje `::error`),
  wystawia **sticky** komentarz (marker HTML, aktualizacja zamiast spamu) przez `GITHUB_TOKEN`.
- [ ] Przykładowe workflow'y w `docs/ci/`: PG z `services: ghcr.io/.../phantomrows-postgres:18`, MySQL z `services: mysql:8.4`,
  wariant "stats.json w repo" i wariant "stats.json z artefaktu / S3 / secrets".
- [ ] Wyjście SARIF (opcjonalnie, tani dodatek; PlanTwin to ma, więc warto mieć parytet).
- [ ] Testowe repo `phantomrows-demo` z prawdziwym otwartym PR-em, w którym Action wystawia czerwony komentarz.
  Ten PR to główny "dowód działania" do promocji.

DoD: Action opublikowany na Marketplace (wymaga publicznego repo, `action.yml` w root, release tag `v0.1.0`,
`branding` w action.yml), link do czerwonego PR-a w README.

### Faza 4 — Release engineering (tydzień 8: do 9 lut 2027)

- [ ] `cargo dist init`: binarki linux-x86_64/aarch64 (musl), macOS x86_64/arm64, windows; installer `curl | sh`,
  Homebrew tap (`mysma-9403/homebrew-tap`), checksums, SBOM/attestations (`actions/attest-build-provenance`).
- [ ] `cargo publish` crate CLI (+ core jako biblioteka), `cargo binstall` metadata.
- [ ] Obrazy `ghcr.io/<user>/phantomrows-postgres:{18}` budowane w CI, multi-arch, podpisane cosign (opcjonalnie).
- [ ] Wersjonowanie: semver, `CHANGELOG.md` (Keep a Changelog), `cargo-release` lub ręczny tag; `release-plz` jeśli
  chcesz pełną automatyzację.
- [ ] Higiena repo: `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, issue templates (bug/feature/engine-support),
  PR template, labels (`good first issue`, `engine:postgres`, `engine:mysql`), `dependabot.yml`, branch protection.

DoD: tag `v0.1.0` → GitHub Release z binarkami, `brew install`, `cargo install phantomrows`, obraz w GHCR, wszystko
zweryfikowane na czystej maszynie/VM.

### Faza 5 — Dokumentacja i materiały pokazowe (tydzień 8-9, równolegle)

- [ ] README (EN): one-liner, GIF 20 s (vhs) pokazujący czerwony `check`, "Why" w 3 zdaniach z liczbami ze spike'a,
  quickstart PG i MySQL po 5 komend, tabela porównawcza (regresql / planTwin / pgshape / videx / phantomrows:
  silniki, rozszerzenie, redakcja PII, single binary, Action), sekcja "Limitations" (extended stats, brak I/O,
  tokenizacja zmienia selektywność literałów).
- [ ] mdBook na GitHub Pages: how it works (z diagramem i wyjaśnieniem `estimate_rel_size`), bezpieczeństwo/PII,
  reguły i progi, format stats, FAQ ("czy mogę użyć PG 14 na produkcji?", "czy to zastępuje testy wydajności?" nie).
- [ ] `bench/`: skrypt + wyniki wierności planów (pagila/sakila), w README badge-tabelka "plan shape fidelity".
- [ ] Post blogowy (EN) na launch: "Production query plans in CI without production data, for Postgres *and* MySQL",
  z wyjaśnieniem pułapki `relpages` i podejściem do PII. Własny blog lub dev.to; zgłoszenie do Planet PostgreSQL.

### Faza 6 — Launch i promocja (tydzień 10: cel wtorek-czwartek, 16-18 lut 2027)

Kolejność w jednym tygodniu (nie wszystko jednego dnia):
1. Dzień 1 (wt): post blogowy + Show HN ("Show HN: Phantomrows – production query plans in CI with zero production
   rows, Postgres and MySQL") ok. 14:00-15:00 CET; odpowiadać na komentarze przez 6-8 h.
2. Dzień 1-2: r/PostgreSQL, r/mysql, r/rust (ton: "zbudowałem, szukam feedbacku", z linkiem do czerwonego PR-a), Lobsters (tag databases, rust).
3. Dzień 2-3: zgłoszenia do newsletterów: Postgres Weekly, DB Weekly, This Week in Rust (sekcja project updates),
   MySQL/MariaDB community (Planet MariaDB, lefred/Percona community Slack).
4. Dzień 3: LinkedIn (PL + EN), X/Mastodon (#PostgreSQL #MySQL #rustlang), tip do Simona Willisona (pisał o portable stats).
5. Tydzień 2 po launchu: PR-y do awesome-postgres, awesome-mysql, awesome-rust; wpis na ecohub MariaDB; CFP:
   PGConf.dev 2027, PGConf.EU 2027, Percona Live / FOSDEM 2028 PostgreSQL devroom; lokalnie: meetupy Postgres/Rust w Warszawie.
6. "Pochwalenie się" na profilu: pinned repo, opis "creator of phantomrows", krótki post po polsku z historią
   "od pomysłu do działającego narzędzia w 10 tygodni" i liczbami (gwiazdki, instalacje, pierwsze issue).

Metryki pierwszego miesiąca do śledzenia: gwiazdki, pobrania Release/brew, instalacje Action (Marketplace), issue od
obcych osób, pierwszy zewnętrzny PR, wzmianki w newsletterach.

### Faza 7 — Po launchu (miesiące 2-3)

- [ ] Triage issue w 48 h, cotygodniowe patch release'y, roadmapa publiczna w `ROADMAP.md`/Projects.
- [ ] v0.2: przechwytywanie zapytań z testów (PG: `log_statement=all` / `pg_stat_statements` na bazie testowej;
  MySQL: `general_log` do tabeli), dedup i normalizacja; wsparcie ORM-ów przez pliki logów.
- [ ] v0.3: sugestie indeksów przez HypoPG (PG) i "what-if" przez VIDEX lub proste heurystyki (MySQL); eksport
  trendów do JSON pod przyszły dashboard (zalążek warstwy Cloud z dokumentu pomysłu, poza repo OSS).
- [ ] PG 19 (jesień 2027): `pg_restore_extended_stats()`, usunąć ograniczenie extended stats.

---

## 4. Harmonogram zbiorczy

| Tydzień | Daty | Kamień milowy |
|---|---|---|
| 1 | 15-22 gru 2026 | repo publiczne, spike PG+MySQL+MariaDB z liczbami, rozszerzenie C i obraz shadow |
| 2-4 | 23 gru - 12 sty 2027 | PG end-to-end, testy integracyjne, demo PG |
| 5-6 | 13-26 sty | MySQL + MariaDB end-to-end, demo MySQL |
| 7 | 27 sty - 2 lut | Action + sticky comment + repo demo z czerwonym PR-em |
| 8 | 3-9 lut | cargo-dist, GHCR, brew, crates.io, higiena repo, v0.1.0 |
| 8-9 | 3-15 lut | README + GIF + docs + benchmark + post blogowy |
| 10 | 16-18 lut | launch (HN, Reddit, newslettery), tydzień odpowiadania |
| 11+ | od 23 lut | triage, v0.2 (capture zapytań), CFP, awesome-listy |

Święta 24 gru - 2 sty wliczone jako półtora tygodnia niższej wydajności.

---

## 5. Ryzyka i mitygacje

| Ryzyko | Prawdopodob. | Mitygacja |
|---|---|---|
| Skalowanie `reltuples` przez planistę (0 stron = 0 wierszy) | pewne | rozszerzenie C + gotowy obraz; `doctor` wykrywa brak hooka; tryb "scaled" tylko z ostrzeżeniem. Alternatywa (alokacja pustych stron INSERT/DELETE przy wyłączonym autovacuum) odrzucona: wymaga generowania wierszy pod dowolne constrainty, FK, NOT NULL; VACUUM obcina puste strony |
| Autovacuum/ANALYZE nadpisuje statystyki | wysokie | obraz z `autovacuum=off`; `inject --lock` ustawia `autovacuum_enabled=false` per tabela; `doctor` ostrzega; nigdy nie uruchamiać ANALYZE w shadow |
| MySQL `innodb_stats_auto_recalc` nadpisze stats przy pierwszych zapisach | średnie | `doctor` + `SET GLOBAL innodb_stats_auto_recalc=OFF` + `STATS_AUTO_RECALC=0` per tabela po inject |
| Histogramy MySQL < 8.0.31 nie do wstrzyknięcia | średnie | wspierać od 8.0.31, dokumentować; bez histogramów nadal działają `n_rows` i `n_diff_pfx` |
| Wyciek PII w MCV/histogramach | wysokie bez redakcji | domyślnie `tokens` dla tekstu, `drop` dla json/bytea; raport redakcji; test, że żaden string z "prod" nie trafia do pliku bez allowlisty |
| Fałszywe alarmy (szum kosztów) | wysokie | gate na kształcie planu + ratio z progiem, nie na kosztach absolutnych; `--fail-on` konfigurowalne; baseline w repo |
| Pokrycie przez RegreSQL (394★, aktywne) | średnie | nie konkurować wprost na PG; komunikować MySQL + single binary + redakcja; porównanie uczciwe, bez ataków; rozważ wspólny format stats |
| Wypalenie solo-dev przy 10-tygodniowym planie | średnie | twarde DoD per faza; publiczne repo od dnia 1 (presja + wczesny feedback); nie rozszerzać zakresu v0.1 |
| Zmiany w `EXPLAIN FORMAT=JSON` między wersjami MySQL/PG | niskie | testy integracyjne w macierzy wersji; parser tolerancyjny (serde `#[serde(default)]`) |

---

## 6. Pierwsze 10 kroków (do zrobienia zaraz po akceptacji planu)

1. Potwierdź nazwę i licencję (sekcja 1).
2. Uruchom Docker Desktop; `brew install libpq` (pg_dump 18).
3. `git branch -M main`; przebuduj `Cargo.toml` na workspace z nową nazwą; usuń plik z pomysłami z repo.
4. `gh repo create <nazwa> --public --license apache-2.0 --source . --push` + opis + topics
   (postgresql, mysql, mariadb, query-planner, ci, github-actions, rust, database-performance).
5. CI: fmt + clippy + test na ubuntu/macos; Dependabot.
6. Spike PG (pagila, stats-only dump, hook) i zapis wyników.
7. Rozszerzenie C + Dockerfile `shadow-postgres:18`, publikacja na GHCR.
8. Spike MySQL 8.4 i MariaDB 11 (sakila) i zapis wyników.
9. Decyzja go/no-go na podstawie `bench/RESULTS.md`.
10. Start Fazy 1: `phantomrows-core` (format stats, model planu, fingerprint, diff).

## Źródła techniczne

- PG 18 funkcje administracyjne: https://www.postgresql.org/docs/18/functions-admin.html
- pg_dump 18 eksportuje statystyki z PG 14-17: https://postgres.ai/blog/20260324-pg18-stats-upgrade-across-versions
- Pułapka `estimate_rel_size` i hook: https://boringsql.com/posts/regresql-extension/ , https://boringsql.com/posts/portable-stats/
- MySQL persistent stats i FLUSH TABLE: https://dev.mysql.com/doc/refman/8.4/en/innodb-persistent-stats.html ,
  https://www.percona.com/blog/updating-innodb-table-statistics-manually/
- MySQL 8.0.31 `UPDATE HISTOGRAM ... USING DATA`: https://dev.mysql.com/doc/relnotes/mysql/8.0/en/news-8-0-31.html
- MariaDB EITS: https://mariadb.com/kb/en/engine-independent-table-statistics/
- Konkurencja: https://github.com/boringsql/regresql , https://github.com/raunaksahahere/planTwin ,
  https://github.com/shbhro/pgshape , https://github.com/bytedance/videx
