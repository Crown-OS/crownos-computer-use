use serde::Serialize;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

const LIMIT: usize = 300;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Local OCR needs Tesseract and English language data. {0}")]
    Engine(#[from] std::io::Error),
    #[error("Local OCR could not read this image")]
    Unreadable,
    #[error("Local OCR exceeded its time limit")]
    Timeout,
}

#[derive(Debug, Serialize)]
pub struct Reading {
    pub words: Vec<Word>,
    pub truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct Word {
    pub text: String,
    pub confidence: f32,
    pub pixels: [u32; 4],
}

fn word(line: &str) -> Option<Word> {
    let mut cells = line.splitn(12, '\t');
    if cells.next()? != "5" {
        return None;
    }
    let left = cells.nth(5)?.parse().ok()?;
    let top = cells.next()?.parse().ok()?;
    let width = cells.next()?.parse().ok()?;
    let height = cells.next()?.parse().ok()?;
    let confidence = cells.next()?.parse().ok()?;
    let text = cells.next()?.trim();
    if !(40.0..=100.0).contains(&confidence) || text.is_empty() || width == 0 || height == 0 {
        return None;
    }
    Some(Word {
        text: text.chars().take(200).collect(),
        confidence,
        pixels: [left, top, width, height],
    })
}

/// # Errors
///
/// Returns an error if the local recognizer fails or exceeds its budget.
pub async fn recognize(png: &[u8]) -> Result<Reading, Error> {
    timeout(Duration::from_secs(6), run(png))
        .await
        .map_err(|_| Error::Timeout)?
}

async fn run(png: &[u8]) -> Result<Reading, Error> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") || png.len() > 32 * 1024 * 1024 {
        return Err(Error::Unreadable);
    }
    let mut process = Command::new("tesseract")
        .args([
            "stdin",
            "stdout",
            "-l",
            "eng",
            "--psm",
            "11",
            "-c",
            "tessedit_create_tsv=1",
        ])
        .env("OMP_THREAD_LIMIT", "2")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut input = process.stdin.take().ok_or(Error::Unreadable)?;
    let mut output = process
        .stdout
        .take()
        .ok_or(Error::Unreadable)?
        .take(1024 * 1024);
    let mut data = String::new();
    tokio::try_join!(
        async move { input.write_all(png).await },
        output.read_to_string(&mut data)
    )?;
    if output.limit() == 0 || !process.wait().await?.success() {
        return Err(Error::Unreadable);
    }
    let mut found = data.lines().filter_map(word);
    let words = found.by_ref().take(LIMIT).collect();
    Ok(Reading {
        words,
        truncated: found.next().is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_confident_words_have_image_bounds() {
        let row = "5\t1\t1\t1\t1\t2\t20\t40\t50\t60\t97.4\tApply";
        assert_eq!(word(row).map(|w| w.pixels), Some([20, 40, 50, 60]));
        assert!(word(&row.replace("97.4", "20")).is_none());
        assert!(word("bad").is_none());
    }
}
