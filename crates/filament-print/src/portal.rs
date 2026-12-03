//! The desktop's print dialog and print queue, through the XDG desktop
//! portal (`org.freedesktop.portal.Print`), which works the same inside a
//! Flatpak and on the host: [`prepare`] shows the dialog and returns the
//! chosen paper, the document is rendered for it, and [`Prepared::print`]
//! hands the PDF to the printer the user picked.
//!
//! These calls block (the dialog for as long as it is open); call them off
//! the UI thread.

use crate::{PageSetup, PrintJob, render_pdf};
use ashpd::desktop::ResponseError;
use ashpd::desktop::print::{Orientation, PageSetup as PortalPageSetup, PrintProxy, Settings};
use std::fmt;
use std::io::{Seek, SeekFrom, Write};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrintError {
    /// No print portal is running (no xdg-desktop-portal, or no backend
    /// that prints).
    NoPortal,
    Failed(String),
}

impl fmt::Display for PrintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoPortal => f.write_str(
                "the desktop has no print service (xdg-desktop-portal with a print backend)",
            ),
            Self::Failed(err) => f.write_str(err),
        }
    }
}

impl std::error::Error for PrintError {}

fn portal_error(err: ashpd::Error) -> PrintError {
    match err {
        ashpd::Error::PortalNotFound(_) => PrintError::NoPortal,
        ashpd::Error::Zbus(ashpd::zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
        {
            PrintError::NoPortal
        }
        err => PrintError::Failed(err.to_string()),
    }
}

/// A print the user confirmed in the dialog.
#[derive(Debug, Clone)]
pub struct Prepared {
    page: PageSetup,
    token: u32,
}

impl Prepared {
    /// The paper the user chose, with the margins asked for in [`prepare`]
    /// (or the printer's, when larger).
    pub fn page(&self) -> PageSetup {
        self.page
    }

    /// Sends `pdf` to the printer chosen in the dialog.
    pub fn print(&self, title: &str, pdf: &[u8]) -> Result<(), PrintError> {
        let file = pdf_file(pdf).map_err(|e| PrintError::Failed(e.to_string()))?;
        futures::executor::block_on(async {
            let proxy = PrintProxy::new().await?;
            proxy
                .print(None, title, &file, Some(self.token), true)
                .await?
                .response()
        })
        .map_err(portal_error)
    }
}

/// Shows the print dialog for a document called `title`. `Ok(None)` when
/// the user cancels it.
pub fn prepare(title: &str, margin_mm: f32) -> Result<Option<Prepared>, PrintError> {
    let response = futures::executor::block_on(async {
        let proxy = PrintProxy::new().await?;
        proxy
            .prepare_print(
                None,
                title,
                Settings::default(),
                PortalPageSetup::default(),
                None,
                true,
            )
            .await?
            .response()
    });
    match response {
        Ok(prepared) => Ok(Some(Prepared {
            page: page_setup(&prepared.page_setup, margin_mm),
            token: prepared.token,
        })),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(err) => Err(portal_error(err)),
    }
}

/// Shows the print dialog, renders `job` for the chosen paper and prints it.
/// Returns the number of pages, or `None` when the user cancelled.
pub fn print(job: &PrintJob, margin_mm: f32) -> Result<Option<usize>, PrintError> {
    let Some(prepared) = prepare(&job.title, margin_mm)? else {
        return Ok(None);
    };
    let pdf = render_pdf(job, &prepared.page())
        .map_err(|e| PrintError::Failed(format!("could not lay out the pages: {e:#}")))?;
    prepared.print(&job.title, &pdf.bytes)?;
    Ok(Some(pdf.pages))
}

/// The portal's page setup (millimeters) as the sheet to render, falling
/// back to the locale's paper for anything missing.
fn page_setup(setup: &PortalPageSetup, margin_mm: f32) -> PageSetup {
    let fallback = PageSetup::for_locale();
    let positive = |v: Option<f64>| v.filter(|v| v.is_finite() && *v > 0.0).map(|v| v as f32);
    let (mut width, mut height) = match (positive(setup.width), positive(setup.height)) {
        (Some(w), Some(h)) => (w, h),
        _ => (fallback.width_mm, fallback.height_mm),
    };
    let landscape = matches!(
        setup.orientation,
        Some(Orientation::Landscape | Orientation::ReverseLandscape)
    );
    // The paper's size is given upright; a landscape sheet is printed on its side.
    if landscape != (width > height) {
        std::mem::swap(&mut width, &mut height);
    }
    let margin = |v: Option<f64>| {
        v.filter(|v| v.is_finite())
            .map_or(0.0, |v| v as f32)
            .max(margin_mm)
    };
    PageSetup {
        width_mm: width,
        height_mm: height,
        margin_top_mm: margin(setup.margin_top),
        margin_right_mm: margin(setup.margin_right),
        margin_bottom_mm: margin(setup.margin_bottom),
        margin_left_mm: margin(setup.margin_left),
    }
}

/// `pdf` in an unlinked temporary file, positioned at its start, for the
/// portal to read through its descriptor.
fn pdf_file(pdf: &[u8]) -> std::io::Result<std::fs::File> {
    let dir = std::env::temp_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut attempt = 0;
    loop {
        let path = dir.join(format!(
            "filament-print-{}-{stamp}-{attempt}.pdf",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let _ = std::fs::remove_file(&path);
                file.write_all(pdf)?;
                file.flush()?;
                file.seek(SeekFrom::Start(0))?;
                return Ok(file);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn landscape_sheets_are_wider_than_tall() {
        let upright = PortalPageSetup::default()
            .width(210.0)
            .height(297.0)
            .orientation(Orientation::Landscape);
        let page = page_setup(&upright, 15.0);
        assert_eq!((page.width_mm, page.height_mm), (297.0, 210.0));
        let portrait = PortalPageSetup::default()
            .width(215.9)
            .height(279.4)
            .orientation(Orientation::Portrait)
            .margin_top(20.0)
            .margin_left(3.0);
        let page = page_setup(&portrait, 15.0);
        assert_eq!((page.width_mm, page.height_mm), (215.9, 279.4));
        assert_eq!(page.margin_top_mm, 20.0);
        assert_eq!(page.margin_left_mm, 15.0);
    }

    #[test]
    fn missing_sizes_fall_back_to_the_locale_paper() {
        let page = page_setup(&PortalPageSetup::default(), 12.0);
        let fallback = PageSetup::for_locale();
        assert_eq!(page.width_mm, fallback.width_mm);
        assert_eq!(page.margin_bottom_mm, 12.0);
    }

    #[test]
    fn the_pdf_file_reads_back_from_the_start() {
        let mut file = pdf_file(b"%PDF-1.7 test").unwrap();
        let mut back = String::new();
        file.read_to_string(&mut back).unwrap();
        assert_eq!(back, "%PDF-1.7 test");
    }
}
