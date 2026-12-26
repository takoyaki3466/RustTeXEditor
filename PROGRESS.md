# PROGRESS

## 引き継ぎ
### 決定事項
- `SPEC.md` は追加分3まで実装済み、**追加分4（エージェント向けの CLI `texed`）は承認済みで実装中**。設計は聞き直さない。Gemini は使わない。段階ごとにテストが通ったら main にコミットし、push は利用者の指示があるときだけ（`origin` は公開）。`.architect/` と `AGENTS.md` のその1行は、公開するか未定なのでコミットに含めない（部分ステージ）
- 追加分4で決めた細部（SPEC の変更履歴に未記入）：`fix` は番号でなく内容のハッシュの ID（`k…`）／`at` に `start`・`end` も可／`show` は見出しなら節の全部、フローは `flow` に渡せる手順／ビルド中は `temp` のロックを放し、rev が同じときだけ commit／`do --build` は組めなくても編集を残し終了コード 4／どちらかにそろえるだけのテンプレートでは、句読点を文書の多い方に合わせる／JSON のキーは文字順
- 通し確認（`--test ui`）は `TE_PART`（main new image input math flow live export fix kits）に分けて同時5つまで、窓は触らない。終了コードでなく「通し確認 …：成功」が10そろうかで判断する。TeX Live 2026 は `C:/texlive/2026`（自動で見つかる）
### 変更済みファイル
- コミット済み `bbb0894`（未 push）：段階1と、段階2の操作・commit・rebase（`crates/core` の `elements` `desk` `gate` `session` `place` `operations/{mod,fields,text}`、`crates/cli`、`tests/agent.rs`）
- **未コミット（段階3と、段階4のビルド）**：`operations/float.rs`（fig table code flow）、`operations/source.rs`（url bib cite math fix）、`compile.rs`（`temp/build/` で組む・前の結果の再利用）、`crates/cli/tests/cli.rs`、これに伴う `session` `desk` `live` `flow` `punctuation` `operations/{mod,text}`・`crates/cli`・`tests/agent.rs` の変更。`AGENTS.md`・`PROGRESS.md` も未コミット
### 残タスク
- 検査の状態：`--test agent` は26件成功（ビルドと句読点の変更より前）。`--test cli` は5件中3件が失敗し、直した後（試験の文書を ltjsarticle に、`ref` の形、句読点）の再実行は中断した。画面の通し確認は、`place.rs` への移動の後まだ一度も動かしていない
- 段階4の残り：E6 の計測（release、約5,000行で `map` と `do` が中央値 100 ms 以内。超えたら 10 ms 超の部分だけキャッシュ）、E7 の画面の自動読み直しと通し確認の `reload` の組（`crates/app/src/build.rs` の `watch` は `.tex` を見ていない）
- 段階5：`docs/CLI.md`、`agents/texed/SKILL.md`、`scripts/bench_cli.py`、README・THIRD-PARTY、zip・msi（`texed.exe` も同梱）、`checker`、SPEC の状態・チェックリスト・変更履歴。前からの未確認：msi の実際のインストール、CI の実行
### 次の最初のアクション
- `/code SPEC.md の続き` で始め、`cargo fmt --all` の後に `cargo clippy --workspace --all-targets -- -D warnings` と `cargo test -p te-core -p texed` を通し、未コミット分を段階3・4（ビルド）としてコミットしてから E6 へ進む

## 作業記録
- 2026-12-24 下調べ、聞き取り、画面案の作成、仕様の承認まで完了した
- 2026-12-24 実装、通し確認、計測、zip と msi の作成まで完了した
- 2026-12-24 追加要件書01 と P2 の設計を `SPEC.md` の「追加分」に書き、承認を得た（実装はまだ）
- 2026-12-24 追加分をすべて実装し、進捗バーと画面の動きを加え、zip と msi を作り直した
- 2026-12-24 「新しい文書」（空の文書かテンプレートから、新しいフォルダに作る）を加え、zip と msi を作り直した
- 2026-12-24 新しい文書を選んだフォルダに直接置き、画像を `figures/` に写す（落とす・貼り付けるも可）ようにし、PDF の出力先の初期値を最初に読む TeX の隣にした
- 2026-12-24 テンプレートから作るとき、原本を包む `1/original` などのフォルダを外し、選んだフォルダの直下に置くようにした。作った後はフォルダを開き、設定が効くようにした
- 2026-12-24 pLaTeX・upLaTeX で画像を入れると「no BoundingBox」で止まっていたのを直した（`engine.rs` の `measure`。shell escape は切ったまま）
- 2026-12-26 追加要件書02 の聞き取りをし、設計を `SPEC.md` の「追加分3」に書いて承認を得た（実装はまだ）
- 2026-12-26 追加分3（補完、検索と置換、数式、フローチャート、下へのはみ出し）を実装し、checker の指摘6件を直し、zip と msi を作り直した
- 2026-12-26 `cli.md`（エージェント向けの CLI）の聞き取りをし、設計を `SPEC.md` の「追加分4」に書いて承認を得た（実装はまだ）
- 2026-12-26 画像の写し方を変え、通し確認の10組がすべて成功した。zip と msi を作り直した
