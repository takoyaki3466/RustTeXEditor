---
name: texed
description: TeX の文書（.tex）の段落・見出し・図・表・数式・コード・参考文献を、texed で安全に編集する。RustTexEditor で書いているレポートを直す・書き足す・調べる・組むときに使う。
---

# texed

`.tex` を直接読んだり書き換えたりせず、`texed` を使う。編集は `temp` にたまり、`commit` で正本に反映される。

## 手順
1. 直す所の文字がわかれば `texed map --find "文字"` で ID を探す。構成は `texed map`、節の中身は `texed show <見出しのID>`。全文は読まない。
2. 操作の JSON をファイルに書き、`texed do -f ops.json --commit` で反映する。続けて行う編集は1回にまとめる。
3. 組めたときだけ反映するなら `texed do -f ops.json --build --commit`。

文書の外のフォルダで動かすときは、どの命令にも `-C <文書のフォルダ>` を付ける。

## 操作
```json
[{"op":"text","at":"in:sec:a","text":"新しい段落。$x^2$ や \\ref{fig:a} を書ける。"},
 {"op":"sub","id":"p4f1c","from":"旧","to":"新"},
 {"op":"table","id":"tab:t","set":{"B3":"0.95"}},
 {"op":"fig","at":"after:p4f1c","file":"img/a.png","caption":"題","label":"fig:b","width":80}]
```
ほかに `head` `move` `del` `list` `code` `flow` `math` `url` `bib` `cite` `fix`。項目は `texed help <操作>` で確かめる。

- 場所：`after:ID`・`before:ID`・`in:見出しのID`（節の終わり）・`start`・`end`
- `"as":"x"` を付けると、後の操作で `@x`、本文で `\\ref{@x}` と指せる
- 本文に環境・見出し・定義は書けない。専用の操作を使う

## 止まったとき
| 終了コード | すること |
|---|---|
| 1 | 何も書かれていない。`err` の `hint` に従って直す。`stale` なら、返ってきた今の ID を使う |
| 3 | `conflict` なら `texed rebase`、`busy` なら少し待つ |
| 4 | 編集は `temp` に残っている。`err` の要素を直すか、`texed undo` |

- `texed check` の `fix` にある ID は、`{"op":"fix","id":"…"}` で使える。
- 利用者が頼んでいない `reset` はしない。先に `texed status` で、たまっている編集を確かめる。
