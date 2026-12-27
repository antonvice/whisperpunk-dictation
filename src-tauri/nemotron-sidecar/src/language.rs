//! Keep automatic recognition inside the user's English/Russian pair.
//! Native Nemotron accepts one locale or unrestricted auto, not a locale list.
#[derive(Debug)]
pub struct Decoded {
    pub text: String,
    pub raw: String,
    // Mean native token confidence (entropy based; not a calibrated probability).
    pub confidence: Option<f32>,
}

fn tags(text: &str) -> impl Iterator<Item = (std::ops::Range<usize>, &str)> {
    text.match_indices('<').filter_map(move |(start, _)| {
        let end = start + text[start..].find('>')? + 1;
        let locale = &text[start + 1..end - 1];
        let (language, region) = locale.split_once('-')?;
        ((2..=3).contains(&language.len())
            && (2..=4).contains(&region.len())
            && language.bytes().all(|b| b.is_ascii_lowercase())
            && region.bytes().all(|b| b.is_ascii_uppercase()))
        .then_some((start..end, language))
    })
}

fn accepts(raw: &str, policy: &str, require_tag: bool) -> bool {
    let languages: Vec<_> = tags(raw).map(|(_, language)| language).collect();
    (!require_tag || !languages.is_empty())
        && languages.iter().all(|language| match policy {
            "en_ru" => matches!(*language, "en" | "ru"),
            "en" => *language == "en",
            "ru" => *language == "ru",
            _ => false,
        })
}

fn clean(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (range, _) in tags(text) {
        output.push_str(&text[cursor..range.start]);
        if output.chars().last().is_some_and(|c| !c.is_whitespace())
            && text[range.end..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
        {
            output.push(' ');
        }
        cursor = range.end;
    }
    output.push_str(&text[cursor..]);
    // Nemotron can surround a word with its unknown-token marker.
    if output.contains("<unk>") {
        output = output.replace("<unk>", "");
    }
    // Removing an inline tag can leave two spaces. Preserve paragraph breaks,
    // Unicode names, punctuation and everything that is actual dictated text.
    output
        .lines()
        .map(|line| {
            line.split(' ')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

pub fn hint(policy: &str) -> Result<Option<&'static str>, String> {
    match policy {
        "en_ru" => Ok(None),
        "en" => Ok(Some("en-US")),
        "ru" => Ok(Some("ru-RU")),
        _ => Err("Choose EN + RU, English, or Russian".into()),
    }
}

pub fn preview(policy: &str, result: &Decoded) -> String {
    if accepts(&result.raw, policy, false) {
        clean(&result.text)
    } else {
        String::new()
    }
}

pub fn recognize(
    policy: &str,
    mut decode: impl FnMut(Option<&str>) -> Result<Decoded, String>,
) -> Result<Decoded, String> {
    let hint = hint(policy)?;
    let mut first = decode(hint)?;
    first.text = clean(&first.text);
    if first.text.is_empty() || accepts(&first.raw, policy, hint.is_none()) {
        return Ok(first);
    }
    if hint.is_some() {
        return Err("The selected language was not recognized. Try EN + RU.".into());
    }
    let mut best: Option<Decoded> = None;
    for locale in ["en-US", "ru-RU"] {
        let mut candidate = decode(Some(locale))?;
        candidate.text = clean(&candidate.text);
        if candidate.text.is_empty() || !accepts(&candidate.raw, policy, false) {
            continue;
        }
        let score = |result: &Decoded| result.confidence.filter(|p| p.is_finite()).unwrap_or(-1.0);
        if best
            .as_ref()
            .is_none_or(|prior| score(&candidate) > score(prior))
        {
            best = Some(candidate);
        }
    }
    best.ok_or_else(|| "Could not recognize English or Russian. Please try again.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn result(text: &str, confidence: f32) -> Decoded {
        Decoded {
            text: text.into(),
            raw: text.into(),
            confidence: Some(confidence),
        }
    }
    #[test]
    fn mixed_english_russian_stays_one_pass_and_keeps_both_scripts() {
        let mut calls = 0;
        let output = recognize("en_ru", |hint| {
            calls += 1;
            assert_eq!(hint, None);
            Ok(result("Hello!<en-US> Меня зовут Женя. <ru-RU>", 0.98))
        })
        .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(output.text, "Hello! Меня зовут Женя.");
    }
    #[test]
    fn stream_drafts_allow_unfinished_tags_but_never_unwanted_languages() {
        assert_eq!(
            preview("en_ru", &result("First words. Привет", 0.9)),
            "First words. Привет"
        );
        assert_eq!(preview("en_ru", &result("Hello. <en-US>", 0.9)), "Hello.");
        assert_eq!(
            preview("en_ru", &result("Wrong language. <sl-SI>", 0.9)),
            ""
        );
        assert_eq!(preview("ru", &result("Hello. <en-US>", 0.9)), "");
    }
    #[test]
    fn slovenian_guess_is_redecoded_in_only_the_two_allowed_locales() {
        let mut hints = Vec::new();
        let output = recognize("en_ru", |hint| {
            hints.push(hint.map(str::to_owned));
            Ok(match hint {
                None => result("Hello, me ňa zone zoveni żones. <sl-SI>", 0.99),
                Some("en-US") => result("Hello, my name is Jones. <en-US>", 0.90),
                Some("ru-RU") => result("Hello, меня зовут Женя. <ru-RU>", 0.98),
                _ => unreachable!(),
            })
        })
        .unwrap();
        assert_eq!(hints, [None, Some("en-US".into()), Some("ru-RU".into())]);
        assert_eq!(output.text, "Hello, меня зовут Женя.");
    }
    #[test]
    fn untagged_short_audio_is_checked_in_the_allowed_locales() {
        let mut calls = 0;
        let output = recognize("en_ru", |hint| {
            calls += 1;
            Ok(result(
                if hint == Some("ru-RU") {
                    "Привет"
                } else {
                    "Hello"
                },
                if hint == Some("en-US") { 0.99 } else { 0.9 },
            ))
        })
        .unwrap();
        assert_eq!(calls, 3);
        assert_eq!(output.text, "Hello");
    }
    #[test]
    fn an_unwanted_language_is_never_accepted_as_fallback() {
        assert!(recognize("en_ru", |_| Ok(result("Żones. <sl-SI>", 1.0))).is_err());
        assert!(recognize("en", |_| Ok(result("Привет. <ru-RU>", 1.0))).is_err());
        assert!(recognize("ru", |_| Ok(result("Hello. <en-US>", 1.0))).is_err());
    }
    #[test]
    fn explicit_locales_do_not_autodetect_and_silence_does_not_retry() {
        for (policy, expected) in [
            ("en", Some("en-US")),
            ("ru", Some("ru-RU")),
            ("en_ru", None),
        ] {
            let mut calls = 0;
            let output = recognize(policy, |hint| {
                calls += 1;
                assert_eq!(hint, expected);
                Ok(result("", 0.0))
            })
            .unwrap();
            assert_eq!(calls, 1);
            assert_eq!(output.text, "");
        }
        assert!(recognize("xx", |_| panic!("invalid policy reached inference")).is_err());
    }
    #[test]
    fn arbitrary_markup_and_unicode_text_are_preserved() {
        assert_eq!(
            clean("  Hello. <en-US>  Меня зовут Женя. <ru-RU>\nJosé <tag>  <x-y>  "),
            "Hello. Меня зовут Женя.\nJosé <tag> <x-y>"
        );
        assert_eq!(clean("<sl-SI><en-US>"), "");
    }
    #[test]
    fn unknown_tokens_stay_out_of_drafts_finals_and_fallback_selection() {
        let spoken = "Последнее слово <unk>ракета<unk>.";
        assert_eq!(
            preview("en_ru", &result(spoken, 0.9)),
            "Последнее слово ракета."
        );
        let output = recognize("en_ru", |hint| {
            Ok(match hint {
                None => result("Other. <sl-SI>", 1.0),
                Some("en-US") => result("<unk>", 1.0),
                Some("ru-RU") => result(spoken, 0.8),
                _ => unreachable!(),
            })
        })
        .unwrap();
        assert_eq!(output.text, "Последнее слово ракета.");
        assert_eq!(clean("s<unk>cript <tag>"), "script <tag>");
    }
}
