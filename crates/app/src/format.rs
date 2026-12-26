//! Web'deki `lib/format.ts` karşılığı: baş harfler ve Türkçe tarih.

use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike};

const MONTHS: [&str; 12] = [
    "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim",
    "Kasım", "Aralık",
];

pub fn upper_tr(text: &str) -> String {
    text.chars()
        .flat_map(|ch| match ch {
            'i' => vec!['İ'],
            'ı' => vec!['I'],
            other => other.to_uppercase().collect(),
        })
        .collect()
}

pub fn initials(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    let letters: String = match words.as_slice() {
        [] => "?".into(),
        [word] => word.chars().take(2).collect(),
        [first, second, ..] => first
            .chars()
            .take(1)
            .chain(second.chars().take(1))
            .collect(),
    };
    upper_tr(&letters)
}

fn local(iso: &str) -> Option<DateTime<Local>> {
    DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|t| t.with_timezone(&Local))
}

pub fn time(iso: &str) -> String {
    local(iso).map_or_else(String::new, |t| {
        format!("{:02}:{:02}", t.hour(), t.minute())
    })
}

pub fn day_key(iso: &str) -> Option<NaiveDate> {
    local(iso).map(|t| t.date_naive())
}

pub fn day(date: NaiveDate) -> String {
    let month = MONTHS[date.month0() as usize];
    format!("{} {month} {}", date.day(), date.year())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_use_turkish_casing() {
        assert_eq!(initials("irem ışık"), "İI");
        assert_eq!(initials("Deniz"), "DE");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn day_is_written_in_turkish() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
        assert_eq!(day(date), "5 Mart 2026");
    }
}
