//! Settings that can only have certain values: shown as lists, and checked
//! against the same lists when they are saved, restored or read.

use super::html::esc;

/// Languages TMDB has texts in.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en-US", "English (United States)"), ("en-GB", "English (United Kingdom)"), ("en-AU", "English (Australia)"),
    ("en-CA", "English (Canada)"), ("en-IE", "English (Ireland)"), ("en-NZ", "English (New Zealand)"),
    ("ar-AE", "Arabic (UAE)"), ("ar-SA", "Arabic (Saudi Arabia)"), ("be-BY", "Belarusian"), ("bg-BG", "Bulgarian"),
    ("bn-BD", "Bengali"), ("ca-ES", "Catalan"), ("ch-GU", "Chamorro"), ("cs-CZ", "Czech"), ("cy-GB", "Welsh"),
    ("da-DK", "Danish"), ("de-AT", "German (Austria)"), ("de-CH", "German (Switzerland)"), ("de-DE", "German (Germany)"),
    ("el-GR", "Greek"), ("eo-EO", "Esperanto"), ("es-ES", "Spanish (Spain)"), ("es-MX", "Spanish (Mexico)"),
    ("et-EE", "Estonian"), ("eu-ES", "Basque"), ("fa-IR", "Persian"), ("fi-FI", "Finnish"), ("fr-CA", "French (Canada)"),
    ("fr-FR", "French (France)"), ("ga-IE", "Irish"), ("gl-ES", "Galician"), ("he-IL", "Hebrew"), ("hi-IN", "Hindi"),
    ("hr-HR", "Croatian"), ("hu-HU", "Hungarian"), ("id-ID", "Indonesian"), ("it-IT", "Italian"), ("ja-JP", "Japanese"),
    ("ka-GE", "Georgian"), ("kk-KZ", "Kazakh"), ("kn-IN", "Kannada"), ("ko-KR", "Korean"), ("lt-LT", "Lithuanian"),
    ("lv-LV", "Latvian"), ("ml-IN", "Malayalam"), ("ms-MY", "Malay"), ("nb-NO", "Norwegian"), ("nl-BE", "Dutch (Belgium)"),
    ("nl-NL", "Dutch (Netherlands)"), ("pl-PL", "Polish"), ("pt-BR", "Portuguese (Brazil)"), ("pt-PT", "Portuguese (Portugal)"),
    ("ro-RO", "Romanian"), ("ru-RU", "Russian"), ("si-LK", "Sinhala"), ("sk-SK", "Slovak"), ("sl-SI", "Slovenian"),
    ("sq-AL", "Albanian"), ("sr-RS", "Serbian"), ("sv-SE", "Swedish"), ("ta-IN", "Tamil"), ("te-IN", "Telugu"),
    ("th-TH", "Thai"), ("tl-PH", "Tagalog"), ("tr-TR", "Turkish"), ("uk-UA", "Ukrainian"), ("vi-VN", "Vietnamese"),
    ("zh-CN", "Chinese (China)"), ("zh-HK", "Chinese (Hong Kong)"), ("zh-TW", "Chinese (Taiwan)"), ("zu-ZA", "Zulu"),
];

/// Countries by two-letter code ("gb" and "uk" are the same one).
const COUNTRIES: &[(&str, &str)] = &[
        ("ad", "Andorra"), ("ae", "United Arab Emirates"), ("af", "Afghanistan"), ("al", "Albania"), ("am", "Armenia"),
        ("ao", "Angola"), ("ar", "Argentina"), ("at", "Austria"), ("au", "Australia"), ("az", "Azerbaijan"),
        ("ba", "Bosnia and Herzegovina"), ("bb", "Barbados"), ("bd", "Bangladesh"), ("be", "Belgium"), ("bg", "Bulgaria"),
        ("bh", "Bahrain"), ("bo", "Bolivia"), ("br", "Brazil"), ("bs", "Bahamas"), ("by", "Belarus"), ("bz", "Belize"),
        ("ca", "Canada"), ("ch", "Switzerland"), ("cl", "Chile"), ("cn", "China"), ("co", "Colombia"), ("cr", "Costa Rica"),
        ("cu", "Cuba"), ("cy", "Cyprus"), ("cz", "Czechia"), ("de", "Germany"), ("dk", "Denmark"), ("do", "Dominican Republic"),
        ("dz", "Algeria"), ("ec", "Ecuador"), ("ee", "Estonia"), ("eg", "Egypt"), ("es", "Spain"), ("fi", "Finland"),
        ("fr", "France"), ("gb", "United Kingdom"), ("ge", "Georgia"), ("gh", "Ghana"), ("gr", "Greece"), ("gt", "Guatemala"),
        ("hk", "Hong Kong"), ("hn", "Honduras"), ("hr", "Croatia"), ("ht", "Haiti"), ("hu", "Hungary"), ("id", "Indonesia"),
        ("ie", "Ireland"), ("il", "Israel"), ("in", "India"), ("iq", "Iraq"), ("ir", "Iran"), ("is", "Iceland"), ("it", "Italy"),
        ("jm", "Jamaica"), ("jo", "Jordan"), ("jp", "Japan"), ("ke", "Kenya"), ("kr", "South Korea"), ("kw", "Kuwait"),
        ("kz", "Kazakhstan"), ("lb", "Lebanon"), ("lk", "Sri Lanka"), ("lt", "Lithuania"), ("lu", "Luxembourg"), ("lv", "Latvia"),
        ("ma", "Morocco"), ("md", "Moldova"), ("me", "Montenegro"), ("mk", "North Macedonia"), ("mn", "Mongolia"), ("mt", "Malta"),
        ("mx", "Mexico"), ("my", "Malaysia"), ("ng", "Nigeria"), ("ni", "Nicaragua"), ("nl", "Netherlands"), ("no", "Norway"),
        ("np", "Nepal"), ("nz", "New Zealand"), ("om", "Oman"), ("pa", "Panama"), ("pe", "Peru"), ("ph", "Philippines"),
        ("pk", "Pakistan"), ("pl", "Poland"), ("pr", "Puerto Rico"), ("pt", "Portugal"), ("py", "Paraguay"), ("qa", "Qatar"),
        ("ro", "Romania"), ("rs", "Serbia"), ("ru", "Russia"), ("sa", "Saudi Arabia"), ("se", "Sweden"), ("sg", "Singapore"),
        ("si", "Slovenia"), ("sk", "Slovakia"), ("sv", "El Salvador"), ("th", "Thailand"), ("tn", "Tunisia"), ("tr", "Turkey"),
        ("tt", "Trinidad and Tobago"), ("tw", "Taiwan"), ("ua", "Ukraine"), ("uk", "United Kingdom"), ("us", "United States"),
        ("uy", "Uruguay"), ("uz", "Uzbekistan"), ("ve", "Venezuela"), ("vn", "Vietnam"), ("xk", "Kosovo"), ("za", "South Africa"),
    ];

/// The country for a two-letter code (lower case).
pub fn country(code: &str) -> Option<&'static str> {
    COUNTRIES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

pub fn is_language(code: &str) -> bool {
    LANGUAGES.iter().any(|(c, _)| *c == code)
}

/// "US": age ratings by country, as TMDB writes them.
pub fn is_rating_country(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|c| c.is_ascii_uppercase()) && code != "UK" && country(&code.to_ascii_lowercase()).is_some()
}

/// "us" or "uk": logo countries, as tv-logos writes them.
pub fn is_logo_country(code: &str) -> bool {
    code != "gb" && country(code).is_some()
}

fn option(value: &str, label: &str, selected: &str) -> String {
    format!(r#"<option value="{}"{}>{}</option>"#, esc(value), if value == selected { " selected" } else { "" }, esc(label))
}

pub fn language_options(selected: &str) -> String {
    LANGUAGES.iter().map(|(c, n)| option(c, n, selected)).collect()
}

fn sorted(skip: &str) -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<_> = COUNTRIES.iter().copied().filter(|(c, _)| *c != skip).collect();
    v.sort_by_key(|(_, n)| *n);
    v
}

pub fn rating_country_options(selected: &str) -> String {
    sorted("uk").iter().map(|(c, n)| option(&c.to_ascii_uppercase(), n, selected)).collect()
}

/// With `none`, a first choice without a value (a guide that uses the default).
pub fn logo_country_options(selected: &str, none: Option<&str>) -> String {
    let first = none.map(|l| option("", l, selected)).unwrap_or_default();
    first + &sorted("gb").iter().map(|(c, n)| option(c, n, selected)).collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_values() {
        assert!(is_language("en-US") && is_language("pt-BR"));
        for bad in ["", "en", "EN-us", "xx-XX", "en-US&api_key=1", "<script>", "en-US\n"] {
            assert!(!is_language(bad), "{bad:?}");
        }
        assert!(is_rating_country("US") && is_rating_country("GB"));
        for bad in ["", "us", "UK", "ZZ", "U", "USA", "..", "É"] {
            assert!(!is_rating_country(bad), "{bad:?}");
        }
        assert!(is_logo_country("us") && is_logo_country("uk"));
        for bad in ["", "gb", "zz", "../", "US"] {
            assert!(!is_logo_country(bad), "{bad:?}");
        }
        assert!(language_options("fr-FR").contains(r#"<option value="fr-FR" selected>"#));
        assert!(logo_country_options("", Some("Default")).starts_with(r#"<option value="" selected>Default"#));
    }
}
