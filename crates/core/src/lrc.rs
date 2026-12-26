use crate::models::LyricLine;

/// Parses standard LRC text (supporting `[mm:ss.xx]`, `[mm:ss.xxx]`, `[mm:ss]`,
/// and multiple timestamps per line). Returns lines sorted by `timestamp_ms`.
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();

    for raw_line in lrc.lines() {
        let mut rest = raw_line.trim();
        if rest.is_empty() {
            continue;
        }

        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(end) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..end];
            if let Some(ts) = parse_timestamp(tag) {
                timestamps.push(ts);
                rest = &rest[end + 1..];
            } else {
                // Metadata tag such as [ar:...], [ti:...], [offset:...]
                rest = "";
                break;
            }
        }

        if timestamps.is_empty() {
            continue;
        }

        let text = rest.trim().to_string();
        for ts in timestamps {
            lines.push(LyricLine {
                timestamp_ms: ts,
                text: text.clone(),
            });
        }
    }

    lines.sort_by_key(|l| l.timestamp_ms);
    lines
}

fn parse_timestamp(tag: &str) -> Option<u64> {
    let (min_str, sec_part) = tag.split_once(':')?;
    let mins: u64 = min_str.trim().parse().ok()?;
    let (sec_str, frac_str) = match sec_part.split_once('.') {
        Some((s, f)) => (s, Some(f)),
        None => match sec_part.split_once(':') {
            Some((s, f)) => (s, Some(f)),
            None => (sec_part, None),
        },
    };
    let secs: u64 = sec_str.trim().parse().ok()?;
    let frac_ms: u64 = match frac_str {
        None => 0,
        Some(f) => {
            let f = f.trim();
            if f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            match f.len() {
                1 => f.parse::<u64>().ok()? * 100,
                2 => f.parse::<u64>().ok()? * 10,
                3 => f.parse::<u64>().ok()?,
                _ => f[..3].parse::<u64>().ok()?,
            }
        }
    };

    mins.checked_mul(60_000)?
        .checked_add(secs.checked_mul(1_000)?)?
        .checked_add(frac_ms)
}

/// Binary searches for the active lyric line index at `position_ms`.
/// Returns `None` if `lines` is empty or `position_ms` is before the first line.
pub fn current_lyric_index(lines: &[LyricLine], position_ms: u64) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let idx = lines.partition_point(|line| line.timestamp_ms <= position_ms);
    if idx == 0 {
        None
    } else {
        Some(idx - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflowing_timestamp_does_not_abort_lyrics_loading() {
        let lines = parse_lrc("[18446744073709551615:00]bad\n[00:02]ok");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "ok");
    }

    #[test]
    fn parses_standard_and_multi_timestamp_lrc() {
        let input = "\
[ti:Test Song]
[ar:Singer]
[00:01.20]First line
[00:05.500]Second line
[00:10.00][00:20.00]Chorus
[00:15]Third line
";
        let parsed = parse_lrc(input);
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].timestamp_ms, 1200);
        assert_eq!(parsed[0].text, "First line");
        assert_eq!(parsed[1].timestamp_ms, 5500);
        assert_eq!(parsed[2].timestamp_ms, 10000);
        assert_eq!(parsed[2].text, "Chorus");
        assert_eq!(parsed[3].timestamp_ms, 15000);
        assert_eq!(parsed[3].text, "Third line");
        assert_eq!(parsed[4].timestamp_ms, 20000);
        assert_eq!(parsed[4].text, "Chorus");
    }

    #[test]
    fn binary_search_finds_exact_and_between_lines() {
        let lines = parse_lrc("[00:02.00]A\n[00:05.00]B\n[00:10.00]C\n");
        assert_eq!(current_lyric_index(&lines, 1999), None);
        assert_eq!(current_lyric_index(&lines, 2000), Some(0));
        assert_eq!(current_lyric_index(&lines, 4999), Some(0));
        assert_eq!(current_lyric_index(&lines, 5000), Some(1));
        assert_eq!(current_lyric_index(&lines, 9999), Some(1));
        assert_eq!(current_lyric_index(&lines, 15000), Some(2));
        assert_eq!(current_lyric_index(&[], 1000), None);
    }
}
