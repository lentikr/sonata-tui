use qrcode::{Color, EcLevel, QrCode};

use crate::error::{Result, SonataError};
use crate::models::{ProviderId, QrSession};

const QUIET_ZONE: usize = 2;

/// Generates an ISO/IEC 18004 QR boolean matrix (`true` = dark module) with a white quiet zone.
pub fn qr_matrix(data: &str) -> Result<Vec<Vec<bool>>> {
    let code = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M)
        .map_err(|e| SonataError::Qr(e.to_string()))?;

    let width = code.width();
    let padded = width + QUIET_ZONE * 2;
    let mut matrix = vec![vec![false; padded]; padded];

    for y in 0..width {
        for x in 0..width {
            let dark = matches!(code[(x, y)], Color::Dark);
            matrix[y + QUIET_ZONE][x + QUIET_ZONE] = dark;
        }
    }

    Ok(matrix)
}

/// Renders a QR matrix to compact UTF-8 half-blocks with white background quiet zone semantics.
///
/// Using inverted half-blocks (where dark modules are rendered as black spaces/glyphs on white
/// terminals or crisp `█`/`▀`/`▄` white-on-black on dark terminals):
/// We use dark-terminal friendly rendering where light (quiet zone / white) modules are `█`
/// and dark modules are space `' '`, which scans reliably with phone cameras on dark TUI themes.
pub fn matrix_to_half_blocks(matrix: &[Vec<bool>]) -> String {
    if matrix.is_empty() {
        return String::new();
    }
    let height = matrix.len();
    let width = matrix[0].len();
    let mut out = String::new();

    for y in (0..height).step_by(2) {
        for x in 0..width {
            // Invert polarity so quiet zone renders bright/white on dark terminals.
            let top_white = !matrix[y][x];
            let bottom_white = if y + 1 < height {
                !matrix[y + 1][x]
            } else {
                true
            };
            let ch = match (top_white, bottom_white) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            out.push(ch);
        }
        if y + 2 < height {
            out.push('\n');
        }
    }

    out
}

pub fn render_qr_half_blocks(data: &str) -> Result<String> {
    let matrix = qr_matrix(data)?;
    Ok(matrix_to_half_blocks(&matrix))
}

pub fn build_qr_session(provider: ProviderId, key: String, url: String) -> Result<QrSession> {
    let matrix = qr_matrix(&url)?;
    let half_blocks = matrix_to_half_blocks(&matrix);
    Ok(QrSession {
        provider,
        key,
        url,
        matrix,
        half_blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_matrix_has_white_quiet_zone_and_square_shape() {
        let matrix = qr_matrix("https://music.163.com/login?codekey=test123").unwrap();
        assert!(!matrix.is_empty());
        let h = matrix.len();
        assert_eq!(h, matrix[0].len());
        // Quiet zone border must all be light (false).
        for x in 0..h {
            assert!(!matrix[0][x], "top quiet zone must be light");
            assert!(!matrix[h - 1][x], "bottom quiet zone must be light");
            assert!(!matrix[x][0], "left quiet zone must be light");
            assert!(!matrix[x][h - 1], "right quiet zone must be light");
        }
        // Inside there must be dark modules.
        assert!(matrix.iter().flatten().any(|&v| v));
    }

    #[test]
    fn half_blocks_are_non_empty_and_uniform_width() {
        let rendered = render_qr_half_blocks("https://login-user.kugou.com/v2/qrcode").unwrap();
        let lines: Vec<&str> = rendered.lines().collect();
        assert!(lines.len() >= 10);
        let expected_w = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == expected_w));
    }
}
