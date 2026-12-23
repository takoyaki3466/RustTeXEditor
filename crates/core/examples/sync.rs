//! SyncTeX の対応を調べる。`sync <synctex.gz> <ファイル> <行>…`

use te_core::synctex::Sync;

fn main() {
    let mut arguments = std::env::args().skip(1);
    let sync = Sync::load(std::path::Path::new(&arguments.next().unwrap())).unwrap();
    let file = arguments.next().unwrap();
    for line in arguments {
        let line: usize = line.parse().unwrap();
        match sync.forward(&file, line - 1) {
            Some(place) => {
                let back = sync.inverse(place.page, place.x + 2., place.y + place.height / 2.);
                println!("{line}: {place:?} -> {:?}", back.map(|(_, line)| line + 1));
            }
            None => println!("{line}: なし"),
        }
    }
}
