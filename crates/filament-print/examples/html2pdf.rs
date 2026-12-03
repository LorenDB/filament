//! Renders an HTML file to a PDF the way the apps print, for checking
//! layout and page breaks: `cargo run -p filament-print --example html2pdf
//! -- page.html out.pdf [a4|letter]`. Images load from the HTML file's folder,
//! and the apps' Geist fonts are offered besides the system's.

use filament_print::{LocalFiles, PageSetup, PrintJob, Section, file_base_url, render_pdf};
use std::path::PathBuf;
use std::sync::Arc;

/// The regular and semibold Geist faces the apps bundle.
const FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/Geist-Regular.ttf"),
    include_bytes!("../../../assets/fonts/Geist-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/GeistMono-Regular.ttf"),
];

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (Some(input), Some(output)) = (args.next(), args.next()) else {
        anyhow::bail!("usage: html2pdf INPUT.html OUTPUT.pdf [a4|letter]");
    };
    let page = match args.next().and_then(|s| s.into_string().ok()).as_deref() {
        Some("a4") => PageSetup::A4,
        Some("letter") => PageSetup::LETTER,
        _ => PageSetup::for_locale(),
    };
    let input = std::fs::canonicalize(PathBuf::from(input))?;
    let mut section = Section::new(std::fs::read_to_string(&input)?, "");
    section.net = Some(Arc::new(LocalFiles));
    section.base_url = input.parent().and_then(file_base_url);
    let mut job = PrintJob::new(
        input.file_stem().unwrap_or_default().to_string_lossy(),
        "filament-print html2pdf",
    );
    job.fonts = FONTS;
    job.sections.push(section);
    let pdf = render_pdf(&job, &page)?;
    std::fs::write(&output, &pdf.bytes)?;
    eprintln!("{} pages, {} bytes", pdf.pages, pdf.bytes.len());
    Ok(())
}
