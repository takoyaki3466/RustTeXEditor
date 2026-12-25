//! PDF を読んで絵にする。Windows 標準の部品（Windows.Data.Pdf）を使う。

use std::sync::Arc;

use gpui::RenderImage;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Graphics::Imaging::BitmapEncoder;
use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};
use windows::core::Result;

/// ページの大きさは、1/96 インチを単位とする。
#[derive(Clone)]
pub struct Pdf {
    inner: PdfDocument,
    /// 読んだ中身。比べる元として残すときに使う。
    pub bytes: Arc<Vec<u8>>,
    pub pages: Arc<Vec<(f32, f32)>>,
    /// 指定した幅に対して、実際にできる絵の幅。画面の拡大率が掛かることがある。
    ratio: f32,
}

impl Pdf {
    /// 時間がかかるので、画面とは別のスレッドで呼ぶこと。ファイルは開いたままにしない。
    pub fn load(bytes: &[u8]) -> Result<Self> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(bytes)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        let inner = PdfDocument::LoadFromStreamAsync(&stream)?.join()?;
        let pages = (0..inner.PageCount()?)
            .map(|number| {
                let size = inner.GetPage(number)?.Size()?;
                Ok((size.Width, size.Height))
            })
            .collect::<Result<_>>()?;
        let bytes = Arc::new(bytes.to_vec());
        let mut pdf = Self { inner, bytes, pages: Arc::new(pages), ratio: 1. };
        const PROBE: u32 = 120;
        pdf.ratio = pdf.bitmap(0, PROBE)?.width() as f32 / PROBE as f32;
        Ok(pdf)
    }

    /// 幅 `width` 画素の絵にする。
    pub fn render(&self, page: usize, width: u32) -> Result<Arc<RenderImage>> {
        let width = (width as f32 / self.ratio).round().max(1.) as u32;
        Ok(Arc::new(RenderImage::new([image::Frame::new(self.bitmap(page, width)?)])))
    }

    pub(crate) fn bitmap(&self, page: usize, width: u32) -> Result<image::RgbaImage> {
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(width)?;
        options.SetBitmapEncoderId(BitmapEncoder::BmpEncoderId()?)?;
        let stream = InMemoryRandomAccessStream::new()?;
        self.inner
            .GetPage(page as u32)?
            .RenderWithOptionsToStreamAsync(&stream, &options)?
            .join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut bytes = vec![0; size as usize];
        reader.ReadBytes(&mut bytes)?;
        bitmap(&bytes).ok_or_else(windows::core::Error::empty)
    }
}

/// 32 ビットの BMP を、上から並んだ青・緑・赤・不透明度にする。
fn bitmap(bytes: &[u8]) -> Option<image::RgbaImage> {
    let number = |at: usize| Some(i32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let (start, width, height) = (number(10)? as usize, number(18)?, number(22)?);
    let bits = u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?);
    if !bytes.starts_with(b"BM") || bits != 32 || width <= 0 {
        return None;
    }
    let (stride, rows) = (width as usize * 4, height.unsigned_abs() as usize);
    let body = bytes.get(start..start + stride * rows)?;
    let mut pixels = Vec::with_capacity(body.len());
    for row in 0..rows {
        // 高さが正なら、下の行から入っている。
        let row = if height > 0 { rows - 1 - row } else { row };
        pixels.extend_from_slice(&body[row * stride..(row + 1) * stride]);
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[3] = 255;
    }
    image::RgbaImage::from_raw(width as u32, rows as u32, pixels)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 200×100 pt の1ページ。左下に黒い四角がある。
    pub fn sample() -> Vec<u8> {
        let content = "0 0 50 50 re f";
        let objects = [
            "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".to_owned(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R>>".to_owned(),
            format!("<</Length {}>>stream\n{content}\nendstream", content.len()),
        ];
        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut places = Vec::new();
        for (number, object) in objects.iter().enumerate() {
            places.push(pdf.len());
            pdf += &format!("{} 0 obj{object}endobj\n", number + 1);
        }
        let table = pdf.len();
        pdf += "xref\n0 5\n0000000000 65535 f \n";
        for place in places {
            pdf += &format!("{place:010} 00000 n \n");
        }
        pdf += &format!("trailer<</Size 5/Root 1 0 R>>\nstartxref\n{table}\n%%EOF");
        pdf.into_bytes()
    }

    #[test]
    fn renders_a_page() {
        let pdf = Pdf::load(&sample()).unwrap();
        assert_eq!(pdf.pages.len(), 1);
        let (width, height) = pdf.pages[0];
        assert!((width / height - 2.).abs() < 0.01);
        let image = pdf.render(0, 400).unwrap();
        let width = image.size(0).width.0 as usize;
        assert!(width.abs_diff(400) <= 1, "{width}");
        let bytes = image.as_bytes(0).unwrap();
        let pixel = |x: usize, y: usize| bytes[(y * width + x) * 4];
        assert!(pixel(20, 180) < 40, "左下は黒");
        assert!(pixel(300, 20) > 215, "右上は白");
    }

    #[test]
    fn broken_data_is_an_error() {
        assert!(Pdf::load(b"not a pdf").is_err());
        assert!(bitmap(b"BM").is_none());
    }
}
