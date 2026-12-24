//! 誤った文書を実際に組み、TeX の文が辞書の説明になることを確かめる。TeX がなければ飛ばす。

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use te_core::engine::{self, Job, Recipe, Toolchain};
use te_core::explain::explain;
use te_core::texlog;

/// 使うパッケージ、本文、出るはずの説明の一部。
const CASES: &[(&str, &str, &str)] = &[
    ("", r"\foo", r"コマンド「\foo」"),
    ("", r"\begin{foo}x\end{foo}", "環境「foo」"),
    ("", r"\begin{center}x\end{quote}", r"\begin{center} が、\end{quote} で"),
    ("", r"\newcommand{\section}{x}", r"「\section」は、もう"),
    ("", r"\usepackage{array}", r"\begin{document} より前にしか"),
    ("", r"\setcounter{foo}{1}", "カウンタ「foo」"),
    ("", r"\setcounter{page}{30}\alph{page}", "番号が大きすぎて"),
    ("", r"\newcommand{\x}[1]{#2}", "# の番号"),
    ("", "\\textbf{x\n\ny", "「\\textbf」が閉じないまま"),
    ("", r"\section{x}}", "「}」が余分"),
    ("", "\\makeatletter\\def\\x#1{}\\x{a\n\nb}", "段落が終わりました"),
    ("", r"$\frac{a$", r"「\frac」が閉じないまま"),
    ("", r"a_b", "数式の外で"),
    ("", r"$$a$ b", "「$」1つで"),
    ("", r"\[ \[ a \]", "重なっています"),
    ("", r"$a^b^c$", "「^」が続けて"),
    ("", r"$a_b_c$", "「_」が続けて"),
    ("", r"$\left( a$", r"\right がありません"),
    ("", r"$a \right)$", r"\left がありません"),
    ("", r"$\left a \right)$", "括弧がありません"),
    ("amsmath", "\\begin{equation}\\begin{align}a\\end{align}\\end{equation}", "別の数式の環境"),
    ("", r"a & b", "「&」は"),
    ("", r"a # b", "「#」は"),
    ("", "あ", "この TeX では出せません"),
    ("none-such", "x", "パッケージ「none-such」"),
    ("", r"\input{none}", "ファイル「none.tex」"),
    ("graphicx", r"\includegraphics{none.png}", "ファイル「none.png」"),
    ("graphicx", r"\includegraphics{main.tex}", "読めません"),
    ("[foo]{array}\\usepackage", "x", "指定「foo」"),
    ("", "\\begin{tabular}{l}a & b\\end{tabular}", "列指定より多く"),
    ("", "\\begin{tabular}{l}a \\hline\\end{tabular}", "罫線の命令"),
    ("", "\\begin{tabular}{l}a \\multicolumn{1}{l}{b}\\end{tabular}", "セルの途中"),
    ("array", "\\begin{tabular}{y}a\\end{tabular}", "使えない文字「y"),
    ("", "\\begin{tabular}{y}a\\end{tabular}", "使えない文字があります"),
    ("", r"\caption{x}", "図や表の外"),
    ("", r"\parbox{3cm}{\begin{figure}x\end{figure}}", "置けない所"),
    ("", r"\begin{itemize}x\end{itemize}", r"\item がない"),
    ("", r"\item x", "箇条書きの外"),
    ("", r"\\ x", "改行するもとの行"),
    ("", r"\hspace{abc}", "数がありません"),
    ("", r"\hspace{3}", "単位"),
    ("", r"\hspace{99999cm}", "長さが大きすぎます"),
    ("", "\\verb|x\ny", "行の中で閉じていません"),
    ("", r"\textbf{\verb|x|}", "ほかの命令の中"),
    ("color", r"\textcolor{foo}{x}", "色「foo」"),
    ("", r"\def\x{\x\x}\x", "扱える量を超えました"),
    ("", r"{\fontfamily{zzz}\selectfont x}", "書体"),
    ("hyperref", r"\section{$a$}", "しおり"),
    ("", r"\begin{thebibliography}{9}\end{thebibliography}", "一覧が空"),
    ("", r"\maketitle", "題がありません"),
    ("", r"\begin{figure}[h]\rule{1cm}{30cm}\end{figure}", "1ページに入りません"),
];

#[test]
fn mistakes_are_explained_in_japanese() {
    let tools = Toolchain::detect(None);
    if tools.get("pdflatex").is_none() {
        return println!("pdflatex がないため飛ばす");
    }
    let base = std::env::temp_dir().join(format!("te-explain-{}", std::process::id()));
    let (next, workers) = (AtomicUsize::new(0), 4);
    let failures = std::thread::scope(|scope| {
        let work = || {
            let mut failures = Vec::new();
            while let Some((package, body, expected)) =
                CASES.get(next.fetch_add(1, Ordering::Relaxed))
            {
                let folder = base.join(format!("{:?}", std::thread::current().id()));
                let _ = fs::remove_dir_all(&folder);
                fs::create_dir_all(&folder).unwrap();
                let package = match package.split_once("\\usepackage") {
                    Some((package, _)) => format!("\\usepackage{package}\n"),
                    None if package.is_empty() => String::new(),
                    None => format!("\\usepackage{{{package}}}\n"),
                };
                let text = format!(
                    "\\documentclass{{article}}\n{package}\\begin{{document}}\n{body}\n\\end{{document}}\n"
                );
                fs::write(folder.join("main.tex"), text).unwrap();
                let recipe = Recipe { max_runs: 1, ..Recipe::new("pdflatex") };
                let (root, tools) = ("main.tex".into(), tools.clone());
                let job = Job { folder, root, recipe, tools, quick: true };
                let outcome = engine::run(&job, &Arc::default()).unwrap();
                let messages = texlog::parse(&outcome.log);
                let found: Vec<_> = messages.iter().map(|m| (&m.text, explain(&m.text))).collect();
                let good = found
                    .iter()
                    .any(|(_, e)| e.as_ref().is_some_and(|e| e.message.contains(expected)));
                if !good {
                    failures.push(format!("{body:?} → {expected}：{found:#?}"));
                }
            }
            failures
        };
        let workers: Vec<_> = (0..workers).map(|_| scope.spawn(work)).collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect::<Vec<_>>()
    });
    let _ = fs::remove_dir_all(&base);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
