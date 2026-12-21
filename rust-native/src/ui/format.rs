//! Number and date formats of the approved design.

const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];

fn scaled(value: u64) -> (f64, &'static str) {
    let mut amount = value as f64;
    let mut unit = 0;
    while amount >= 1024. && unit + 1 < UNITS.len() {
        amount /= 1024.;
        unit += 1;
    }
    (amount, UNITS[unit])
}

/// A size in the table: `237 B`, `898.0 KB`, `303.6 GB`. Units are binary, as in Explorer.
pub(super) fn size(value: u64) -> String {
    let (amount, unit) = scaled(value);
    if unit == "B" {
        format!("{value} B")
    } else {
        format!("{amount:.1} {unit}")
    }
}

/// A size with three significant digits: `1.70 TB`, `15.9 GB`, `810 MB`.
pub(super) fn short_size(value: u64) -> String {
    let (amount, unit) = scaled(value);
    if unit == "B" {
        return format!("{value} B");
    }
    // Round first, so that 9.996 shows as 10.0 and not as 10.00.
    let digits = if format!("{amount:.2}").len() <= 4 {
        2
    } else if format!("{amount:.1}").len() <= 4 {
        1
    } else {
        0
    };
    format!("{amount:.digits$} {unit}")
}

/// A count with thousands separators: `70,049`.
pub(super) fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut formatted = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

/// A share of the parent: `54.2 %`.
pub(super) fn percent(fraction: f64) -> String {
    format!("{:.1} %", fraction * 100.)
}

/// Elapsed time as `mm:ss`, or `h:mm:ss` from one hour.
pub(super) fn clock(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours == 0 {
        format!("{minutes:02}:{seconds:02}")
    } else {
        format!("{hours}:{minutes:02}:{seconds:02}")
    }
}

/// A calendar date as `dd.mm.yyyy`.
pub(super) fn date(day: u16, month: u16, year: u16) -> String {
    format!("{day:02}.{month:02}.{year:04}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_follow_the_design() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(237), "237 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(919_552), "898.0 KB");
        assert_eq!(size(326_000_000_000), "303.6 GB");
        assert_eq!(size(1 << 40), "1.0 TB");
        assert_eq!(short_size(1_869_169_767_219), "1.70 TB");
        assert_eq!(short_size(17_072_495_820), "15.9 GB");
        assert_eq!(short_size(849_346_560), "810 MB");
        assert_eq!(short_size(10_736_000_000), "10.0 GB");
        assert_eq!(short_size(512), "512 B");
    }

    #[test]
    fn counts_percents_clocks_and_dates() {
        assert_eq!(count(0), "0");
        assert_eq!(count(70_049), "70,049");
        assert_eq!(count(1_196_887), "1,196,887");
        assert_eq!(percent(0.542), "54.2 %");
        assert_eq!(percent(1.), "100.0 %");
        assert_eq!(clock(4), "00:04");
        assert_eq!(clock(3_725), "1:02:05");
        assert_eq!(date(1, 2, 2026), "01.02.2026");
    }
}
