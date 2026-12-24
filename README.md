# RustTexEditor

Windows 11 用の、日本語のレポートを書くための TeX エディタです。Rust と [GPUI](https://www.gpui.rs/) で作っています。

![ソースと PDF を並べた画面](docs/main.png)

## できること

- **ソースと PDF を並べて表示**：入力に合わせて PDF を更新し、進みぐあいを出します。ソースの行と PDF の場所を行き来できます
- **PDF の出力**：保存先と名前を選び、参照の落ち着いた PDF だけを置きます。途中のファイルは残しません
- **挿入と編集**：見出し、図、表、数式、コード、URL、参照、文献を、画面で入れて直せます。表はセルごとに編集できます
- **長い表とコード**：ページをまたぐ表に変えたり、コードを行の範囲で分けたりできます
- **変更の確認**：ソースを書き換える前に、前と後の違いを見せます。変えた後も「設定」の「変更の記録」から戻せます
- **問題と直し方**：参照の誤り、はみ出す表、混ざった句読点などを見つけ、直し方を示します。TeX のエラーは、日本語と動く図解で説明します
- **PDF の比較**：変更の前や最後に出力した PDF と並べ、見た目の違う所に色を付けます
- **テンプレート**：大学などの配布物を取り込み、余白の変更禁止や図題の位置などの決まりを確かめます。年度の違う版を比べて決まりを引き継いだり、共通の決まりをまとめたりできます
- **文字コード**：UTF-8、Shift_JIS、EUC-JP、ISO-2022-JP を、元の改行と文字コードのまま保存します

![図とコードを入れる画面](docs/table.png)

## 使い方

[TeX Live](https://www.tug.org/texlive/) が必要です。PATH か `C:\texlive` にあれば自動で見つけます。ほかの場所なら「設定」で選びます。

- **インストーラー（`.msi`）**：管理者権限は要りません。スタートメニューに登録されます
- **zip**：展開して `RustTexEditor.exe` を開きます

| キー | 動き |
|---|---|
| F5 | PDF を更新する |
| Ctrl+Shift+E | PDF を出力する |
| Ctrl+S / Ctrl+O | 保存 / 開く |
| Ctrl+F | 見出し・図・表・ラベルなどを探す |
| Ctrl+Alt+J | カーソルの行を PDF で見る |
| PDF を2回押す | その場所のソースへ移る |
| Ctrl+= / Ctrl+- / Ctrl+0 | PDF の大きさ |
| Esc | 戻る |

- 署名がないため、初めて開くときに SmartScreen の警告が出ることがあります
- 通信はしません。AI を使うときは、資料をフォルダに書き出し、答えを取り込む形です
- TeX から外部プログラムを動かす機能（shell escape）は、初めは切ってあります
- 設定は `%APPDATA%\RustTexEditor\`、文書ごとの設定と変更の記録は文書のフォルダの `.texeditor\` にあります

### 同梱のテンプレート

決まりだけを同梱しています。大学の配布物は含みません。手元の zip を選ぶと、同じ内容かを確かめてから文書を作れます。

## 軽さ

| 項目 | 値 |
|---|---|
| 起動から画面が出るまで | 578 ms（7回の中央値） |
| 4,903行の文書で、入力から表示まで | 28 ms（40回の中央値を3回測った中央。最大 50 ms） |
| 4,903行の文書の調べ直し | 9〜33 ms（3回） |
| PDF を表示して待機中の専有メモリ | 70 MB |
| 待機中の CPU（PC 全体に対する割合） | 0.15% |

`scripts/startup.py` と `scripts/measure.py` で測り直せます。値は環境によって変わります。

## 作り方

Rust 1.100 以降、Visual Studio の C++ ビルドツール、Windows SDK が必要です。

```powershell
cargo build --release
```

確かめ方：

```powershell
cargo test --workspace --lib
cargo test -p te-core --test templates
cargo test -p tex-editor --test ui
cargo clippy --workspace --all-targets -- -D warnings
```

`--test ui` は実際の窓を開いて操作します。普段の設定は変わりません。環境変数 `TE_MEASURE` に `1` を入れると、入力の遅れを測ります。

| フォルダ | 中身 |
|---|---|
| `crates/core` | 解析、編集、検査、テンプレート、TeX の実行（画面なし） |
| `crates/app` | 画面 |
| `templates` | 同梱するテンプレートの決まり |
| `vendor` | ガラスの描画を足した GPUI（[変更点](vendor/README.md)） |
| `scripts`・`installer` | 計測、画面写真、ライセンス一覧、zip と msi の作成 |

## ライセンス

[MIT](LICENSE)。`vendor/` は Apache-2.0 のままです。含まれるソフトウェアの一覧は [THIRD-PARTY.md](THIRD-PARTY.md) にあります。
