# Project Map & Operating Rules

## Directory Map
- `SPEC.md` : 仕様書（承認済み・実装済み。「追加分」は追加要件書01 と P2、「追加分3」は追加要件書02、「追加分4」は `cli.md` の設計）
- `追加要件書01.md`・`追加要件書02.md`・`cli.md` : 追加要件の原文（`cli.md` はエージェント向けの CLI）
- `crates/core` : 解析・編集・検査・テンプレート・TeX の実行（画面なし）。`tests/templates.rs` は手元の原本が要る
- `crates/app` : 画面。`src/model.rs` が状態、`src/views/` が各画面。`tests/ui.rs` は実際の窓での通し確認（`TE_SHOTS=<フォルダ>` で画像を残す）
- `templates/` : 同梱の決まり。中身を変えると承認が外れるので、`crates/core/examples/pack.rs` で検証と承認をやり直す
- `scripts/`・`installer/` : 計測、画面写真、直し方の図解（`diagrams.py`）、ライセンス一覧、zip・msi の作成
- `vendor/` : 改造した GPUI（変更点は `vendor/README.md`）
- `docs/` : 利用者の原文。`REQUIREMENTS.md`（要件書）、`UI_RULES.md`（画面の規則）
- `proposal/` : 画面案（採用は `Main`）。コミットしない
- `samples/` : 検証用テンプレートの元の zip（大学の配布物。コミット・公開しない）。`unz.py` で文字化けせずに展開できる
- `AGENTS.md` : 構成と運用ルール（`CLAUDE.md` はこのファイルへの参照）
- `PROGRESS.md` : 進捗の記録

## Operating Rules
1. 大きなファイル操作・ログ解析・一括変換は直接読まず、Pythonスクリプトを作成して実行結果の要約のみを確認すること。
2. 変更前に影響範囲を確認し、最小限の差分で修正すること。
3. 完了前に必ずテストまたは動作確認コマンドを実行し、結果を提示すること。
