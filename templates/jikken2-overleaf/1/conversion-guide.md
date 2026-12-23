# 2年実験（Overleaf）

## 構造

`format_all.tex` が `exp_1.tex` と `exp_2.tex` を読み込む。見た目は `ceexp_style.sty` にある。

## 独自のコマンド

`\fref`・`\tref`・`\eref` は、「図」「表」「式」を付けて参照する。

## 書き方の決まり

確認できたこと：`ceexp_style.sty` の「以下は変更しないこと」の下は変えない。図は自作する。

推定したこと：句読点は「，．」（原本の文例による）。

## PDF の作り方

確認済み（TeX Live 2026、2026-12-24）：

- `xelatex` に外部コマンドの実行を許可すると、PDF ができる。
- 付属の `latexmkrc` は `platex` を指定しているが、`platex` では「Option 'xelatex' used on wrong engine」で止まる。文書クラスの指定（`xelatex`）が正しい。
- `minted` は `latexminted` を動かすため、外部コマンドの実行が要る。Python が入っていないと動かない。

## 未確認のこと

- 題の位置の決まり。
