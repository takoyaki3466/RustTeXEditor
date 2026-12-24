# 変更した GPUI

[GPUI](https://crates.io/crates/gpui) 0.3.0 の一部を、背景を曲げて見せる描画命令を足すために変更したものです。
どちらも元と同じ Apache License 2.0 で、本文は各フォルダーの `LICENSE-APACHE` にあります。
使わない examples は除いています。

| フォルダー | 変更したファイル | 内容 |
|---|---|---|
| `gpui` | `src/window.rs`、`src/scene.rs` | `BackdropStyle` と `Window::paint_backdrop`、複数の形をつなげて描く `Window::paint_backdrop_shapes` を追加 |
| `gpui` | `src/bounds_tree.rs`、`src/scene.rs`、`src/window.rs` | 背景を読む命令の前後で、描画の順番が入れ替わらないようにする処理。[vetro](https://github.com/tuttarealstep/vetro) の `patches/`（Apache-2.0）から取り込んだ |
| `gpui` | `src/window.rs` | キーを打った直後でも、窓の外から落としたファイルを受け取れるように、ファイルのドラッグをマウスの操作として数える |
| `gpui_renderer_d3d11` | `src/backdrop.rs`（新規）、`src/directx_renderer.rs`、`src/shaders.hlsl`、`build.rs` | 背景の写し取り・ぼかし・屈折のシェーダーと、その呼び出し。`lens` が 0 なら軽いガラス、1 ならレンズ状のガラス（縁の光・影・読みやすさの確保を含む）を描く |

GPUI の版を上げるときは、crates.io の同じ版と比べて、上の変更だけを移してください。
