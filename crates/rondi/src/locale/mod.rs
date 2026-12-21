//! Pure-Rust locale types and `LC_TIME` formatting tables.
//!
//! This module has no ambient authority: it never reads environment variables
//! or calls OS locale APIs. Callers pass an explicit [`Locale`] or
//! [`TimeLocale`] value.

mod time_tables;

use std::fmt;
use std::str::FromStr;

/// CLI message locales supported by Rondi's pure-Rust localization: the 20
/// Tier 1 locales followed by 45 further message locales (65 in total).
///
/// Every message locale has a matching [`TimeLocale`], which supplies its
/// [`Locale::code`] and [`Locale::native_name`]. Catalogs for the 45 further
/// locales start as copies of the English catalog until translated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Locale {
    #[default]
    En,
    De,
    Es,
    Fr,
    It,
    PtBr,
    Nl,
    Ru,
    Uk,
    Ja,
    Ko,
    ZhCn,
    ZhTw,
    Ar,
    Hi,
    Pl,
    Tr,
    Sv,
    Vi,
    Id,
    Af,
    Am,
    Ha,
    Ig,
    Mg,
    Rw,
    So,
    Sw,
    Xh,
    Yo,
    Zu,
    Fa,
    He,
    Bn,
    Mr,
    Ta,
    Te,
    Th,
    Ur,
    Bg,
    El,
    Lv,
    PtPt,
    Cs,
    Da,
    Fi,
    Hu,
    Ro,
    Sk,
    Nb,
    Ca,
    Hr,
    Sr,
    Sl,
    Lt,
    Et,
    Ka,
    Ms,
    Fil,
    Ne,
    Pa,
    Gu,
    Kn,
    Ml,
    Bs,
}

/// Locales supported by Rondi's pure-Rust `LC_TIME` formatter (the 20 Tier 1
/// locales plus 53 additional regional and Kadupul locales, 73 in total).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TimeLocale {
    #[default]
    En,
    De,
    Es,
    Fr,
    It,
    PtBr,
    Nl,
    Ru,
    Uk,
    Ja,
    Ko,
    ZhCn,
    ZhTw,
    Ar,
    Hi,
    Pl,
    Tr,
    Sv,
    Vi,
    Id,
    AfZa,
    AmEt,
    ArEg,
    ArMa,
    ArSa,
    BgBg,
    BnBd,
    ElGr,
    EnGb,
    EsMx,
    FaIr,
    FrCa,
    FrMa,
    FrSn,
    HaNg,
    HeIl,
    IgNg,
    LvLv,
    MgMg,
    MrIn,
    PtPt,
    RwRw,
    SoSo,
    SwKe,
    TaIn,
    TeIn,
    ThTh,
    UrPk,
    XhZa,
    YoNg,
    ZuZa,
    CsCz,
    DaDk,
    FiFi,
    HuHu,
    RoRo,
    SkSk,
    NbNo,
    CaEs,
    HrHr,
    SrRs,
    SlSi,
    LtLt,
    EtEe,
    KaGe,
    MsMy,
    FilPh,
    NeNp,
    PaIn,
    GuIn,
    KnIn,
    MlIn,
    BsBa,
}

/// Error returned when parsing an unsupported locale identifier via [`FromStr`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseLocaleError {
    raw: String,
}

impl ParseLocaleError {
    /// The unrecognized input string.
    pub fn raw(&self) -> &str {
        &self.raw
    }
}

impl fmt::Display for ParseLocaleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unsupported locale '{}'", self.raw)
    }
}

impl std::error::Error for ParseLocaleError {}

/// Localized `LC_TIME` names and composite format templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeLocaleData {
    /// Full month names indexed `0..12` (January to December), used by `%B`.
    pub months_full: [&'static str; 12],
    /// Abbreviated month names indexed `0..12` (Jan to Dec), used by `%b`/`%h`.
    pub months_abbr: [&'static str; 12],
    /// Full weekday names indexed `0..7` (Sunday to Saturday), used by `%A`.
    pub weekdays_full: [&'static str; 7],
    /// Abbreviated weekday names indexed `0..7` (Sun to Sat), used by `%a`.
    pub weekdays_abbr: [&'static str; 7],
    /// Ante meridiem indicator (`%p`).
    pub am: &'static str,
    /// Post meridiem indicator (`%p`).
    pub pm: &'static str,
    /// Lowercase ante meridiem indicator (`%P`).
    pub am_lower: &'static str,
    /// Lowercase post meridiem indicator (`%P`).
    pub pm_lower: &'static str,
    /// Locale date-and-time template (`%c`).
    pub date_time_fmt: &'static str,
    /// Locale date template (`%x`).
    pub date_fmt: &'static str,
    /// Locale time template (`%X`).
    pub time_fmt: &'static str,
    /// Locale 12-hour clock time template (`%r`).
    pub time_12h_fmt: &'static str,
}

fn normalize_locale_tag(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip POSIX `@modifier` and `.codeset` suffixes.
    let base = trimmed
        .split('@')
        .next()
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("")
        .trim();
    if base.is_empty() {
        return None;
    }
    Some(base.to_ascii_lowercase().replace('_', "-"))
}

impl Locale {
    /// All 65 supported CLI message locales in canonical order: the 20 Tier 1
    /// locales first, then the 45 further message locales.
    pub const ALL: &[Locale] = &[
        Self::En,
        Self::De,
        Self::Es,
        Self::Fr,
        Self::It,
        Self::PtBr,
        Self::Nl,
        Self::Ru,
        Self::Uk,
        Self::Ja,
        Self::Ko,
        Self::ZhCn,
        Self::ZhTw,
        Self::Ar,
        Self::Hi,
        Self::Pl,
        Self::Tr,
        Self::Sv,
        Self::Vi,
        Self::Id,
        Self::Af,
        Self::Am,
        Self::Ha,
        Self::Ig,
        Self::Mg,
        Self::Rw,
        Self::So,
        Self::Sw,
        Self::Xh,
        Self::Yo,
        Self::Zu,
        Self::Fa,
        Self::He,
        Self::Bn,
        Self::Mr,
        Self::Ta,
        Self::Te,
        Self::Th,
        Self::Ur,
        Self::Bg,
        Self::El,
        Self::Lv,
        Self::PtPt,
        Self::Cs,
        Self::Da,
        Self::Fi,
        Self::Hu,
        Self::Ro,
        Self::Sk,
        Self::Nb,
        Self::Ca,
        Self::Hr,
        Self::Sr,
        Self::Sl,
        Self::Lt,
        Self::Et,
        Self::Ka,
        Self::Ms,
        Self::Fil,
        Self::Ne,
        Self::Pa,
        Self::Gu,
        Self::Kn,
        Self::Ml,
        Self::Bs,
    ];

    /// Canonical BCP-47 language tag for this locale.
    pub const fn code(self) -> &'static str {
        TimeLocale::from_cli_locale(self).code()
    }

    /// Endonym (native name) of this locale.
    pub const fn native_name(self) -> &'static str {
        TimeLocale::from_cli_locale(self).native_name()
    }

    /// Parses a BCP-47 or POSIX locale identifier (such as `de_DE.UTF-8`,
    /// `pt-BR`, `zh_Hant_TW`, `ar-MA`, `fr-CA`, `nb_NO`, `C`, or `POSIX@euro`)
    /// into one of the 65 CLI message locales.
    ///
    /// The identifier is resolved through [`TimeLocale::parse`] and
    /// [`TimeLocale::message_locale`], so regional variants such as `en-GB`,
    /// `es-MX`, `fr-CA`, and `ar-EG` select their language's catalog while
    /// `pt-PT` selects the European Portuguese catalog.
    ///
    /// Returns `None` for empty or unrecognized identifiers.
    pub fn parse(raw: &str) -> Option<Self> {
        TimeLocale::parse(raw).map(TimeLocale::message_locale)
    }

    /// Resolves a POSIX locale environment variable value, falling back to
    /// [`Locale::En`] when empty, `C`/`POSIX`, or unrecognized.
    pub fn from_posix_env(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::En)
    }

    /// Returns the pure-Rust `LC_TIME` formatting tables for this locale.
    pub const fn time_data(self) -> &'static TimeLocaleData {
        TimeLocale::from_cli_locale(self).time_data()
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl FromStr for Locale {
    type Err = ParseLocaleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| ParseLocaleError { raw: s.to_owned() })
    }
}

impl TimeLocale {
    /// All 73 supported pure-Rust `LC_TIME` locales in canonical order.
    pub const ALL: &[TimeLocale] = &[
        Self::En,
        Self::De,
        Self::Es,
        Self::Fr,
        Self::It,
        Self::PtBr,
        Self::Nl,
        Self::Ru,
        Self::Uk,
        Self::Ja,
        Self::Ko,
        Self::ZhCn,
        Self::ZhTw,
        Self::Ar,
        Self::Hi,
        Self::Pl,
        Self::Tr,
        Self::Sv,
        Self::Vi,
        Self::Id,
        Self::AfZa,
        Self::AmEt,
        Self::ArEg,
        Self::ArMa,
        Self::ArSa,
        Self::BgBg,
        Self::BnBd,
        Self::ElGr,
        Self::EnGb,
        Self::EsMx,
        Self::FaIr,
        Self::FrCa,
        Self::FrMa,
        Self::FrSn,
        Self::HaNg,
        Self::HeIl,
        Self::IgNg,
        Self::LvLv,
        Self::MgMg,
        Self::MrIn,
        Self::PtPt,
        Self::RwRw,
        Self::SoSo,
        Self::SwKe,
        Self::TaIn,
        Self::TeIn,
        Self::ThTh,
        Self::UrPk,
        Self::XhZa,
        Self::YoNg,
        Self::ZuZa,
        Self::CsCz,
        Self::DaDk,
        Self::FiFi,
        Self::HuHu,
        Self::RoRo,
        Self::SkSk,
        Self::NbNo,
        Self::CaEs,
        Self::HrHr,
        Self::SrRs,
        Self::SlSi,
        Self::LtLt,
        Self::EtEe,
        Self::KaGe,
        Self::MsMy,
        Self::FilPh,
        Self::NeNp,
        Self::PaIn,
        Self::GuIn,
        Self::KnIn,
        Self::MlIn,
        Self::BsBa,
    ];

    /// Converts a CLI message [`Locale`] into its corresponding [`TimeLocale`].
    pub const fn from_cli_locale(locale: Locale) -> Self {
        match locale {
            Locale::En => Self::En,
            Locale::De => Self::De,
            Locale::Es => Self::Es,
            Locale::Fr => Self::Fr,
            Locale::It => Self::It,
            Locale::PtBr => Self::PtBr,
            Locale::Nl => Self::Nl,
            Locale::Ru => Self::Ru,
            Locale::Uk => Self::Uk,
            Locale::Ja => Self::Ja,
            Locale::Ko => Self::Ko,
            Locale::ZhCn => Self::ZhCn,
            Locale::ZhTw => Self::ZhTw,
            Locale::Ar => Self::Ar,
            Locale::Hi => Self::Hi,
            Locale::Pl => Self::Pl,
            Locale::Tr => Self::Tr,
            Locale::Sv => Self::Sv,
            Locale::Vi => Self::Vi,
            Locale::Id => Self::Id,
            Locale::Af => Self::AfZa,
            Locale::Am => Self::AmEt,
            Locale::Ha => Self::HaNg,
            Locale::Ig => Self::IgNg,
            Locale::Mg => Self::MgMg,
            Locale::Rw => Self::RwRw,
            Locale::So => Self::SoSo,
            Locale::Sw => Self::SwKe,
            Locale::Xh => Self::XhZa,
            Locale::Yo => Self::YoNg,
            Locale::Zu => Self::ZuZa,
            Locale::Fa => Self::FaIr,
            Locale::He => Self::HeIl,
            Locale::Bn => Self::BnBd,
            Locale::Mr => Self::MrIn,
            Locale::Ta => Self::TaIn,
            Locale::Te => Self::TeIn,
            Locale::Th => Self::ThTh,
            Locale::Ur => Self::UrPk,
            Locale::Bg => Self::BgBg,
            Locale::El => Self::ElGr,
            Locale::Lv => Self::LvLv,
            Locale::PtPt => Self::PtPt,
            Locale::Cs => Self::CsCz,
            Locale::Da => Self::DaDk,
            Locale::Fi => Self::FiFi,
            Locale::Hu => Self::HuHu,
            Locale::Ro => Self::RoRo,
            Locale::Sk => Self::SkSk,
            Locale::Nb => Self::NbNo,
            Locale::Ca => Self::CaEs,
            Locale::Hr => Self::HrHr,
            Locale::Sr => Self::SrRs,
            Locale::Sl => Self::SlSi,
            Locale::Lt => Self::LtLt,
            Locale::Et => Self::EtEe,
            Locale::Ka => Self::KaGe,
            Locale::Ms => Self::MsMy,
            Locale::Fil => Self::FilPh,
            Locale::Ne => Self::NeNp,
            Locale::Pa => Self::PaIn,
            Locale::Gu => Self::GuIn,
            Locale::Kn => Self::KnIn,
            Locale::Ml => Self::MlIn,
            Locale::Bs => Self::BsBa,
        }
    }

    /// Maps this `LC_TIME` locale to its nearest CLI message [`Locale`].
    pub const fn message_locale(self) -> Locale {
        match self {
            Self::En | Self::EnGb => Locale::En,
            Self::De => Locale::De,
            Self::Es | Self::EsMx => Locale::Es,
            Self::Fr | Self::FrCa | Self::FrMa | Self::FrSn => Locale::Fr,
            Self::It => Locale::It,
            Self::PtBr => Locale::PtBr,
            Self::Nl => Locale::Nl,
            Self::Ru => Locale::Ru,
            Self::Uk => Locale::Uk,
            Self::Ja => Locale::Ja,
            Self::Ko => Locale::Ko,
            Self::ZhCn => Locale::ZhCn,
            Self::ZhTw => Locale::ZhTw,
            Self::Ar | Self::ArEg | Self::ArMa | Self::ArSa => Locale::Ar,
            Self::Hi => Locale::Hi,
            Self::Pl => Locale::Pl,
            Self::Tr => Locale::Tr,
            Self::Sv => Locale::Sv,
            Self::Vi => Locale::Vi,
            Self::Id => Locale::Id,
            Self::AfZa => Locale::Af,
            Self::AmEt => Locale::Am,
            Self::HaNg => Locale::Ha,
            Self::IgNg => Locale::Ig,
            Self::MgMg => Locale::Mg,
            Self::RwRw => Locale::Rw,
            Self::SoSo => Locale::So,
            Self::SwKe => Locale::Sw,
            Self::XhZa => Locale::Xh,
            Self::YoNg => Locale::Yo,
            Self::ZuZa => Locale::Zu,
            Self::FaIr => Locale::Fa,
            Self::HeIl => Locale::He,
            Self::BnBd => Locale::Bn,
            Self::MrIn => Locale::Mr,
            Self::TaIn => Locale::Ta,
            Self::TeIn => Locale::Te,
            Self::ThTh => Locale::Th,
            Self::UrPk => Locale::Ur,
            Self::BgBg => Locale::Bg,
            Self::ElGr => Locale::El,
            Self::LvLv => Locale::Lv,
            Self::PtPt => Locale::PtPt,
            Self::CsCz => Locale::Cs,
            Self::DaDk => Locale::Da,
            Self::FiFi => Locale::Fi,
            Self::HuHu => Locale::Hu,
            Self::RoRo => Locale::Ro,
            Self::SkSk => Locale::Sk,
            Self::NbNo => Locale::Nb,
            Self::CaEs => Locale::Ca,
            Self::HrHr => Locale::Hr,
            Self::SrRs => Locale::Sr,
            Self::SlSi => Locale::Sl,
            Self::LtLt => Locale::Lt,
            Self::EtEe => Locale::Et,
            Self::KaGe => Locale::Ka,
            Self::MsMy => Locale::Ms,
            Self::FilPh => Locale::Fil,
            Self::NeNp => Locale::Ne,
            Self::PaIn => Locale::Pa,
            Self::GuIn => Locale::Gu,
            Self::KnIn => Locale::Kn,
            Self::MlIn => Locale::Ml,
            Self::BsBa => Locale::Bs,
        }
    }

    /// Canonical BCP-47 tag for this `LC_TIME` locale.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::It => "it",
            Self::PtBr => "pt-BR",
            Self::Nl => "nl",
            Self::Ru => "ru",
            Self::Uk => "uk",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::Ar => "ar",
            Self::Hi => "hi",
            Self::Pl => "pl",
            Self::Tr => "tr",
            Self::Sv => "sv",
            Self::Vi => "vi",
            Self::Id => "id",
            Self::AfZa => "af-ZA",
            Self::AmEt => "am-ET",
            Self::ArEg => "ar-EG",
            Self::ArMa => "ar-MA",
            Self::ArSa => "ar-SA",
            Self::BgBg => "bg-BG",
            Self::BnBd => "bn-BD",
            Self::ElGr => "el-GR",
            Self::EnGb => "en-GB",
            Self::EsMx => "es-MX",
            Self::FaIr => "fa-IR",
            Self::FrCa => "fr-CA",
            Self::FrMa => "fr-MA",
            Self::FrSn => "fr-SN",
            Self::HaNg => "ha-NG",
            Self::HeIl => "he-IL",
            Self::IgNg => "ig-NG",
            Self::LvLv => "lv-LV",
            Self::MgMg => "mg-MG",
            Self::MrIn => "mr-IN",
            Self::PtPt => "pt-PT",
            Self::RwRw => "rw-RW",
            Self::SoSo => "so-SO",
            Self::SwKe => "sw-KE",
            Self::TaIn => "ta-IN",
            Self::TeIn => "te-IN",
            Self::ThTh => "th-TH",
            Self::UrPk => "ur-PK",
            Self::XhZa => "xh-ZA",
            Self::YoNg => "yo-NG",
            Self::ZuZa => "zu-ZA",
            Self::CsCz => "cs-CZ",
            Self::DaDk => "da-DK",
            Self::FiFi => "fi-FI",
            Self::HuHu => "hu-HU",
            Self::RoRo => "ro-RO",
            Self::SkSk => "sk-SK",
            Self::NbNo => "nb-NO",
            Self::CaEs => "ca-ES",
            Self::HrHr => "hr-HR",
            Self::SrRs => "sr-RS",
            Self::SlSi => "sl-SI",
            Self::LtLt => "lt-LT",
            Self::EtEe => "et-EE",
            Self::KaGe => "ka-GE",
            Self::MsMy => "ms-MY",
            Self::FilPh => "fil-PH",
            Self::NeNp => "ne-NP",
            Self::PaIn => "pa-IN",
            Self::GuIn => "gu-IN",
            Self::KnIn => "kn-IN",
            Self::MlIn => "ml-IN",
            Self::BsBa => "bs-BA",
        }
    }

    /// Endonym (native name) of this `LC_TIME` locale.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::Fr => "Français",
            Self::It => "Italiano",
            Self::PtBr => "Português (Brasil)",
            Self::Nl => "Nederlands",
            Self::Ru => "Русский",
            Self::Uk => "Українська",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::Ar => "العربية",
            Self::Hi => "हिन्दी",
            Self::Pl => "Polski",
            Self::Tr => "Türkçe",
            Self::Sv => "Svenska",
            Self::Vi => "Tiếng Việt",
            Self::Id => "Bahasa Indonesia",
            Self::AfZa => "Afrikaans (Suid-Afrika)",
            Self::AmEt => "አማርኛ",
            Self::ArEg => "العربية (مصر)",
            Self::ArMa => "العربية (المغرب)",
            Self::ArSa => "العربية (المملكة العربية السعودية)",
            Self::BgBg => "Български",
            Self::BnBd => "বাংলা",
            Self::ElGr => "Ελληνικά",
            Self::EnGb => "English (UK)",
            Self::EsMx => "Español (México)",
            Self::FaIr => "فارسی",
            Self::FrCa => "Français (Canada)",
            Self::FrMa => "Français (Maroc)",
            Self::FrSn => "Français (Sénégal)",
            Self::HaNg => "Hausa (Najeriya)",
            Self::HeIl => "עברית",
            Self::IgNg => "Igbo",
            Self::LvLv => "Latviešu",
            Self::MgMg => "Malagasy",
            Self::MrIn => "मराठी",
            Self::PtPt => "Português (Portugal)",
            Self::RwRw => "Kinyarwanda",
            Self::SoSo => "Soomaali (Soomaaliya)",
            Self::SwKe => "Kiswahili (Kenya)",
            Self::TaIn => "தமிழ்",
            Self::TeIn => "తెలుగు",
            Self::ThTh => "ไทย",
            Self::UrPk => "اردو",
            Self::XhZa => "isiXhosa",
            Self::YoNg => "Yorùbá",
            Self::ZuZa => "isiZulu",
            Self::CsCz => "Čeština",
            Self::DaDk => "Dansk",
            Self::FiFi => "Suomi",
            Self::HuHu => "Magyar",
            Self::RoRo => "Română",
            Self::SkSk => "Slovenčina",
            Self::NbNo => "Norsk bokmål",
            Self::CaEs => "Català",
            Self::HrHr => "Hrvatski",
            Self::SrRs => "Српски",
            Self::SlSi => "Slovenščina",
            Self::LtLt => "Lietuvių",
            Self::EtEe => "Eesti",
            Self::KaGe => "ქართული",
            Self::MsMy => "Melayu",
            Self::FilPh => "Filipino",
            Self::NeNp => "नेपाली",
            Self::PaIn => "ਪੰਜਾਬੀ",
            Self::GuIn => "ગુજરાતી",
            Self::KnIn => "ಕನ್ನಡ",
            Self::MlIn => "മലയാളം",
            Self::BsBa => "Bosanski",
        }
    }

    /// Parses a BCP-47 or POSIX locale identifier into one of the 73 supported
    /// pure-Rust `LC_TIME` locales, preserving regional conventions such as
    /// `en-GB`, `ar-MA`, `ar-EG`, `ar-SA`, `es-MX`, `fr-CA`, `fr-MA`, `fr-SN`,
    /// and `pt-PT`.
    ///
    /// Each further language has one table regardless of region or script, so
    /// `ca_ES@valencia` selects `ca-ES` and `pa-PK` selects `pa-IN`. The legacy
    /// codes `no` (Norwegian, selecting `nb-NO`), `tl` (Tagalog, selecting
    /// `fil-PH`), `iw`, and `in` are accepted. Serbian always selects the
    /// Cyrillic `sr-RS` table: Rondi has no Latin-script Serbian table, and
    /// `sr_RS@latin` and `sr-Latn` therefore format in Cyrillic.
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = normalize_locale_tag(raw)?;
        if matches!(normalized.as_str(), "c" | "posix") {
            return Some(Self::En);
        }
        let mut parts = normalized.split('-');
        let lang = parts.next()?;
        let rest: Vec<&str> = parts.collect();
        let has_region = |region: &str| rest.contains(&region);
        match lang {
            "en" => Some(if has_region("gb") {
                Self::EnGb
            } else {
                Self::En
            }),
            "de" => Some(Self::De),
            "es" => Some(if has_region("mx") {
                Self::EsMx
            } else {
                Self::Es
            }),
            "fr" => Some(if has_region("ca") {
                Self::FrCa
            } else if has_region("ma") {
                Self::FrMa
            } else if has_region("sn") {
                Self::FrSn
            } else {
                Self::Fr
            }),
            "it" => Some(Self::It),
            "pt" => Some(if has_region("pt") {
                Self::PtPt
            } else {
                Self::PtBr
            }),
            "nl" => Some(Self::Nl),
            "ru" => Some(Self::Ru),
            "uk" => Some(Self::Uk),
            "ja" => Some(Self::Ja),
            "ko" => Some(Self::Ko),
            "zh" => {
                let traditional = rest
                    .iter()
                    .any(|sub| matches!(*sub, "tw" | "hk" | "mo" | "hant"));
                Some(if traditional { Self::ZhTw } else { Self::ZhCn })
            }
            "ar" => Some(if has_region("eg") {
                Self::ArEg
            } else if has_region("ma") {
                Self::ArMa
            } else if has_region("sa") {
                Self::ArSa
            } else {
                Self::Ar
            }),
            "hi" => Some(Self::Hi),
            "pl" => Some(Self::Pl),
            "tr" => Some(Self::Tr),
            "sv" => Some(Self::Sv),
            "vi" => Some(Self::Vi),
            "id" | "in" => Some(Self::Id),
            "af" => Some(Self::AfZa),
            "am" => Some(Self::AmEt),
            "bg" => Some(Self::BgBg),
            "bn" => Some(Self::BnBd),
            "el" => Some(Self::ElGr),
            "fa" => Some(Self::FaIr),
            "ha" => Some(Self::HaNg),
            "he" | "iw" => Some(Self::HeIl),
            "ig" => Some(Self::IgNg),
            "lv" => Some(Self::LvLv),
            "mg" => Some(Self::MgMg),
            "mr" => Some(Self::MrIn),
            "rw" => Some(Self::RwRw),
            "so" => Some(Self::SoSo),
            "sw" => Some(Self::SwKe),
            "ta" => Some(Self::TaIn),
            "te" => Some(Self::TeIn),
            "th" => Some(Self::ThTh),
            "ur" => Some(Self::UrPk),
            "xh" => Some(Self::XhZa),
            "yo" => Some(Self::YoNg),
            "zu" => Some(Self::ZuZa),
            "cs" => Some(Self::CsCz),
            "da" => Some(Self::DaDk),
            "fi" => Some(Self::FiFi),
            "hu" => Some(Self::HuHu),
            "ro" => Some(Self::RoRo),
            "sk" => Some(Self::SkSk),
            "nb" | "no" => Some(Self::NbNo),
            "ca" => Some(Self::CaEs),
            "hr" => Some(Self::HrHr),
            "sr" => Some(Self::SrRs),
            "sl" => Some(Self::SlSi),
            "lt" => Some(Self::LtLt),
            "et" => Some(Self::EtEe),
            "ka" => Some(Self::KaGe),
            "ms" => Some(Self::MsMy),
            "fil" | "tl" => Some(Self::FilPh),
            "ne" => Some(Self::NeNp),
            "pa" => Some(Self::PaIn),
            "gu" => Some(Self::GuIn),
            "kn" => Some(Self::KnIn),
            "ml" => Some(Self::MlIn),
            "bs" => Some(Self::BsBa),
            _ => None,
        }
    }

    /// Resolves a POSIX `LC_TIME` environment variable value, falling back to
    /// [`TimeLocale::En`] when empty, `C`/`POSIX`, or unrecognized.
    pub fn from_posix_env(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::En)
    }

    /// Returns the pure-Rust CLDR `LC_TIME` formatting tables for this locale.
    pub const fn time_data(self) -> &'static TimeLocaleData {
        use time_tables::{
            TIME_AF_ZA, TIME_AM_ET, TIME_AR, TIME_AR_EG, TIME_AR_MA, TIME_AR_SA, TIME_BG_BG,
            TIME_BN_BD, TIME_BS_BA, TIME_CA_ES, TIME_CS_CZ, TIME_DA_DK, TIME_DE, TIME_EL_GR,
            TIME_EN, TIME_EN_GB, TIME_ES, TIME_ES_MX, TIME_ET_EE, TIME_FA_IR, TIME_FI_FI,
            TIME_FIL_PH, TIME_FR, TIME_FR_CA, TIME_FR_MA, TIME_FR_SN, TIME_GU_IN, TIME_HA_NG,
            TIME_HE_IL, TIME_HI, TIME_HR_HR, TIME_HU_HU, TIME_ID, TIME_IG_NG, TIME_IT, TIME_JA,
            TIME_KA_GE, TIME_KN_IN, TIME_KO, TIME_LT_LT, TIME_LV_LV, TIME_MG_MG, TIME_ML_IN,
            TIME_MR_IN, TIME_MS_MY, TIME_NB_NO, TIME_NE_NP, TIME_NL, TIME_PA_IN, TIME_PL,
            TIME_PT_BR, TIME_PT_PT, TIME_RO_RO, TIME_RU, TIME_RW_RW, TIME_SK_SK, TIME_SL_SI,
            TIME_SO_SO, TIME_SR_RS, TIME_SV, TIME_SW_KE, TIME_TA_IN, TIME_TE_IN, TIME_TH_TH,
            TIME_TR, TIME_UK, TIME_UR_PK, TIME_VI, TIME_XH_ZA, TIME_YO_NG, TIME_ZH_CN, TIME_ZH_TW,
            TIME_ZU_ZA,
        };
        match self {
            Self::En => &TIME_EN,
            Self::De => &TIME_DE,
            Self::Es => &TIME_ES,
            Self::Fr => &TIME_FR,
            Self::It => &TIME_IT,
            Self::PtBr => &TIME_PT_BR,
            Self::Nl => &TIME_NL,
            Self::Ru => &TIME_RU,
            Self::Uk => &TIME_UK,
            Self::Ja => &TIME_JA,
            Self::Ko => &TIME_KO,
            Self::ZhCn => &TIME_ZH_CN,
            Self::ZhTw => &TIME_ZH_TW,
            Self::Ar => &TIME_AR,
            Self::Hi => &TIME_HI,
            Self::Pl => &TIME_PL,
            Self::Tr => &TIME_TR,
            Self::Sv => &TIME_SV,
            Self::Vi => &TIME_VI,
            Self::Id => &TIME_ID,
            Self::AfZa => &TIME_AF_ZA,
            Self::AmEt => &TIME_AM_ET,
            Self::ArEg => &TIME_AR_EG,
            Self::ArMa => &TIME_AR_MA,
            Self::ArSa => &TIME_AR_SA,
            Self::BgBg => &TIME_BG_BG,
            Self::BnBd => &TIME_BN_BD,
            Self::ElGr => &TIME_EL_GR,
            Self::EnGb => &TIME_EN_GB,
            Self::EsMx => &TIME_ES_MX,
            Self::FaIr => &TIME_FA_IR,
            Self::FrCa => &TIME_FR_CA,
            Self::FrMa => &TIME_FR_MA,
            Self::FrSn => &TIME_FR_SN,
            Self::HaNg => &TIME_HA_NG,
            Self::HeIl => &TIME_HE_IL,
            Self::IgNg => &TIME_IG_NG,
            Self::LvLv => &TIME_LV_LV,
            Self::MgMg => &TIME_MG_MG,
            Self::MrIn => &TIME_MR_IN,
            Self::PtPt => &TIME_PT_PT,
            Self::RwRw => &TIME_RW_RW,
            Self::SoSo => &TIME_SO_SO,
            Self::SwKe => &TIME_SW_KE,
            Self::TaIn => &TIME_TA_IN,
            Self::TeIn => &TIME_TE_IN,
            Self::ThTh => &TIME_TH_TH,
            Self::UrPk => &TIME_UR_PK,
            Self::XhZa => &TIME_XH_ZA,
            Self::YoNg => &TIME_YO_NG,
            Self::ZuZa => &TIME_ZU_ZA,
            Self::CsCz => &TIME_CS_CZ,
            Self::DaDk => &TIME_DA_DK,
            Self::FiFi => &TIME_FI_FI,
            Self::HuHu => &TIME_HU_HU,
            Self::RoRo => &TIME_RO_RO,
            Self::SkSk => &TIME_SK_SK,
            Self::NbNo => &TIME_NB_NO,
            Self::CaEs => &TIME_CA_ES,
            Self::HrHr => &TIME_HR_HR,
            Self::SrRs => &TIME_SR_RS,
            Self::SlSi => &TIME_SL_SI,
            Self::LtLt => &TIME_LT_LT,
            Self::EtEe => &TIME_ET_EE,
            Self::KaGe => &TIME_KA_GE,
            Self::MsMy => &TIME_MS_MY,
            Self::FilPh => &TIME_FIL_PH,
            Self::NeNp => &TIME_NE_NP,
            Self::PaIn => &TIME_PA_IN,
            Self::GuIn => &TIME_GU_IN,
            Self::KnIn => &TIME_KN_IN,
            Self::MlIn => &TIME_ML_IN,
            Self::BsBa => &TIME_BS_BA,
        }
    }
}

impl From<Locale> for TimeLocale {
    fn from(locale: Locale) -> Self {
        Self::from_cli_locale(locale)
    }
}

impl fmt::Display for TimeLocale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl FromStr for TimeLocale {
    type Err = ParseLocaleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| ParseLocaleError { raw: s.to_owned() })
    }
}

/// Broken-down calendar date and time passed to [`format_strftime`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DateTimeParts {
    /// Full Gregorian year (e.g. `2001`).
    pub year: i32,
    /// Month of the year (`1..=12`).
    pub month: u8,
    /// Day of the month (`1..=31`).
    pub day: u8,
    /// Day of the week (`0` = Sunday .. `6` = Saturday).
    pub weekday: u8,
    /// Day of the year (`1..=366`).
    pub yearday: u16,
    /// Hour of the day (`0..=23`).
    pub hour: u8,
    /// Minute (`0..=59`).
    pub minute: u8,
    /// Second (`0..=60`).
    pub second: u8,
    /// Offset from UTC in seconds (positive east of UTC).
    pub utc_offset_secs: i32,
    /// Time zone abbreviation (e.g. `"UTC"`).
    pub tz_name: String,
    /// Optional Unix epoch timestamp in seconds (for `%s`).
    pub epoch_secs: Option<i64>,
}

impl DateTimeParts {
    /// Converts a Unix timestamp (seconds since `1970-01-01T00:00:00Z`) to
    /// UTC broken-down calendar parts in pure Rust.
    pub fn from_utc_timestamp(secs: i64) -> Self {
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400) as u32;
        let hour = (sod / 3_600) as u8;
        let minute = ((sod % 3_600) / 60) as u8;
        let second = (sod % 60) as u8;
        let (year, month, day, yearday) = civil_from_days(days);
        // 1970-01-01 was Thursday (4).
        let weekday = (days + 4).rem_euclid(7) as u8;
        Self {
            year,
            month,
            day,
            weekday,
            yearday,
            hour,
            minute,
            second,
            utc_offset_secs: 0,
            tz_name: "UTC".to_owned(),
            epoch_secs: Some(secs),
        }
    }
}

/// Safety ceiling on unconstrained [`format_strftime`] output so width
/// modifiers like `%99999999999Y` cannot allocate unbounded memory.
const MAX_STRFTIME_BYTES: usize = 1 << 20;

/// Formats `dt` using a `strftime` format string and the pure-Rust `LC_TIME`
/// tables for `locale` (accepting either [`Locale`] or [`TimeLocale`]).
pub fn format_strftime(fmt: &str, dt: &DateTimeParts, locale: impl Into<TimeLocale>) -> String {
    let mut out = String::with_capacity(fmt.len().min(MAX_STRFTIME_BYTES) + 16);
    format_strftime_into(fmt, dt, locale.into(), &mut out, 0, MAX_STRFTIME_BYTES);
    out
}

/// Formats `dt` with [`format_strftime`] and bounds the result to at most
/// `capacity` bytes (truncating cleanly at a UTF-8 character boundary).
pub fn format_strftime_bytes(
    fmt: &str,
    dt: &DateTimeParts,
    locale: impl Into<TimeLocale>,
    capacity: usize,
) -> Vec<u8> {
    if capacity == 0 {
        return Vec::new();
    }
    let mut formatted = String::with_capacity((fmt.len() + 16).min(capacity));
    format_strftime_into(fmt, dt, locale.into(), &mut formatted, 0, capacity);
    let bytes = formatted.as_bytes();
    if bytes.len() <= capacity {
        return bytes.to_vec();
    }
    let mut end = capacity;
    while end > 0 && !formatted.is_char_boundary(end) {
        end -= 1;
    }
    bytes[..end].to_vec()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PadStyle {
    Default,
    None,
    Space,
    Zero,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaseMod {
    Normal,
    Upper,
    Swap,
}

fn push_bounded_str(out: &mut String, text: &str, limit: usize) {
    let room = limit.saturating_sub(out.len());
    if room == 0 {
        return;
    }
    if text.len() <= room {
        out.push_str(text);
        return;
    }
    let mut end = room;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&text[..end]);
}

fn format_strftime_into(
    fmt: &str,
    dt: &DateTimeParts,
    locale: TimeLocale,
    out: &mut String,
    depth: u8,
    limit: usize,
) {
    // Guard against recursive composite templates or full output buffer.
    if depth > 4 || out.len() >= limit {
        return;
    }
    let data = locale.time_data();
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() && out.len() < limit {
        if bytes[i] != b'%' {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != b'%' {
                i += 1;
            }
            push_bounded_str(out, &fmt[start..i], limit);
            continue;
        }
        let spec_start = i;
        i += 1;
        if i >= bytes.len() {
            push_bounded_str(out, "%", limit);
            break;
        }
        let (flags_end, pad, case_mod) = parse_flags(bytes, i);
        i = flags_end;
        let (width_end, width) = parse_width(fmt, i);
        i = width_end;
        if i < bytes.len() && matches!(bytes[i], b'E' | b'O') {
            i += 1;
        }
        if i >= bytes.len() {
            push_bounded_str(out, &fmt[spec_start..], limit);
            break;
        }
        let conv = bytes[i];
        i += 1;
        let spec = Spec {
            pad,
            case_mod,
            width,
        };
        if !format_conversion(out, dt, locale, data, depth, conv, spec, limit) {
            push_bounded_str(out, &fmt[spec_start..i], limit);
        }
    }
}

/// The flags after `%` starting at `from`: the position after them and the
/// padding and case they select.
fn parse_flags(bytes: &[u8], from: usize) -> (usize, PadStyle, CaseMod) {
    let mut i = from;
    let mut pad = PadStyle::Default;
    let mut case_mod = CaseMod::Normal;
    while i < bytes.len() {
        match bytes[i] {
            b'-' => pad = PadStyle::None,
            b'_' => pad = PadStyle::Space,
            b'0' => pad = PadStyle::Zero,
            b'^' => case_mod = CaseMod::Upper,
            b'#' => case_mod = CaseMod::Swap,
            _ => break,
        }
        i += 1;
    }
    (i, pad, case_mod)
}

/// The optional field width starting at `from`, with the position after it.
fn parse_width(fmt: &str, from: usize) -> (usize, Option<usize>) {
    let bytes = fmt.as_bytes();
    let mut i = from;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let width = if i > from {
        fmt[from..i].parse().ok()
    } else {
        None
    };
    (i, width)
}

#[derive(Clone, Copy)]
struct Spec {
    pad: PadStyle,
    case_mod: CaseMod,
    width: Option<usize>,
}

/// Appends the expansion of conversion `conv`; false when it is not a
/// known conversion.
#[allow(clippy::too_many_arguments)]
fn format_conversion(
    out: &mut String,
    dt: &DateTimeParts,
    locale: TimeLocale,
    data: &TimeLocaleData,
    depth: u8,
    conv: u8,
    spec: Spec,
    limit: usize,
) -> bool {
    let Spec {
        pad,
        case_mod,
        width,
    } = spec;
    match conv {
        b'%' => push_bounded_str(out, "%", limit),
        b'n' => push_bounded_str(out, "\n", limit),
        b't' => push_bounded_str(out, "\t", limit),
        b'a' => push_text(
            out,
            data.weekdays_abbr[(dt.weekday % 7) as usize],
            case_mod,
            width,
            pad,
            limit,
        ),
        b'A' => push_text(
            out,
            data.weekdays_full[(dt.weekday % 7) as usize],
            case_mod,
            width,
            pad,
            limit,
        ),
        b'b' | b'h' => {
            let idx = month_index(dt.month);
            push_text(out, data.months_abbr[idx], case_mod, width, pad, limit);
        }
        b'B' => {
            let idx = month_index(dt.month);
            push_text(out, data.months_full[idx], case_mod, width, pad, limit);
        }
        b'p' => {
            let s = if dt.hour < 12 { data.am } else { data.pm };
            push_text(out, s, case_mod, width, pad, limit);
        }
        b'P' => {
            let s = if dt.hour < 12 {
                data.am_lower
            } else {
                data.pm_lower
            };
            push_text(out, s, case_mod, width, pad, limit);
        }
        b'c' => format_strftime_into(data.date_time_fmt, dt, locale, out, depth + 1, limit),
        b'x' => format_strftime_into(data.date_fmt, dt, locale, out, depth + 1, limit),
        b'X' => format_strftime_into(data.time_fmt, dt, locale, out, depth + 1, limit),
        b'r' => format_strftime_into(data.time_12h_fmt, dt, locale, out, depth + 1, limit),
        b'C' => push_int(
            out,
            i64::from(dt.year).div_euclid(100),
            2,
            b'0',
            pad,
            width,
            limit,
        ),
        b'd' => push_int(out, i64::from(dt.day), 2, b'0', pad, width, limit),
        b'e' => push_int(out, i64::from(dt.day), 2, b' ', pad, width, limit),
        b'D' => format_strftime_into("%m/%d/%y", dt, locale, out, depth + 1, limit),
        b'F' => format_strftime_into("%Y-%m-%d", dt, locale, out, depth + 1, limit),
        b'H' => push_int(out, i64::from(dt.hour), 2, b'0', pad, width, limit),
        b'k' => push_int(out, i64::from(dt.hour), 2, b' ', pad, width, limit),
        b'I' => push_int(out, i64::from(hour12(dt.hour)), 2, b'0', pad, width, limit),
        b'l' => push_int(out, i64::from(hour12(dt.hour)), 2, b' ', pad, width, limit),
        b'j' => push_int(out, i64::from(dt.yearday), 3, b'0', pad, width, limit),
        b'm' => push_int(out, i64::from(dt.month), 2, b'0', pad, width, limit),
        b'M' => push_int(out, i64::from(dt.minute), 2, b'0', pad, width, limit),
        b'R' => format_strftime_into("%H:%M", dt, locale, out, depth + 1, limit),
        b'S' => push_int(out, i64::from(dt.second), 2, b'0', pad, width, limit),
        b'T' => format_strftime_into("%H:%M:%S", dt, locale, out, depth + 1, limit),
        b'u' => {
            let iso_wday = if dt.weekday == 0 { 7 } else { dt.weekday };
            push_int(out, i64::from(iso_wday), 1, b'0', pad, width, limit);
        }
        b'w' => push_int(out, i64::from(dt.weekday % 7), 1, b'0', pad, width, limit),
        b'U' => {
            let yday0 = i32::from(dt.yearday.saturating_sub(1));
            let w = (yday0 + 7 - i32::from(dt.weekday % 7)) / 7;
            push_int(out, i64::from(w), 2, b'0', pad, width, limit);
        }
        b'W' => {
            let yday0 = i32::from(dt.yearday.saturating_sub(1));
            let mon_wday = (i32::from(dt.weekday % 7) + 6) % 7;
            let w = (yday0 + 7 - mon_wday) / 7;
            push_int(out, i64::from(w), 2, b'0', pad, width, limit);
        }
        b'V' => {
            let (_, week) = iso_week_year(dt);
            push_int(out, i64::from(week), 2, b'0', pad, width, limit);
        }
        b'G' => {
            let (iso_year, _) = iso_week_year(dt);
            push_int(out, iso_year, 4, b'0', pad, width, limit);
        }
        b'g' => {
            let (iso_year, _) = iso_week_year(dt);
            push_int(out, iso_year.rem_euclid(100), 2, b'0', pad, width, limit);
        }
        b'y' => push_int(
            out,
            i64::from(dt.year).rem_euclid(100),
            2,
            b'0',
            pad,
            width,
            limit,
        ),
        b'Y' => push_int(out, i64::from(dt.year), 4, b'0', pad, width, limit),
        b'z' => push_utc_offset(out, dt.utc_offset_secs, limit),
        b'Z' => push_text(out, &dt.tz_name, case_mod, width, pad, limit),
        b's' => push_int(out, epoch_seconds(dt), 1, b'0', pad, width, limit),
        _ => return false,
    }
    true
}

/// The hour on a 12-hour clock, where midnight and noon are 12.
fn hour12(hour: u8) -> u8 {
    match hour % 12 {
        0 => 12,
        h => h,
    }
}

fn push_utc_offset(out: &mut String, utc_offset_secs: i32, limit: usize) {
    let sign = if utc_offset_secs < 0 { '-' } else { '+' };
    let abs = utc_offset_secs.unsigned_abs();
    let hours = abs / 3_600;
    let mins = (abs % 3_600) / 60;
    let formatted = format!("{sign}{hours:02}{mins:02}");
    push_bounded_str(out, &formatted, limit);
}

fn epoch_seconds(dt: &DateTimeParts) -> i64 {
    dt.epoch_secs.unwrap_or_else(|| {
        let days = days_from_civil(i64::from(dt.year), dt.month, dt.day);
        days.saturating_mul(86_400)
            .saturating_add(i64::from(dt.hour) * 3_600)
            .saturating_add(i64::from(dt.minute) * 60)
            .saturating_add(i64::from(dt.second))
            .saturating_sub(i64::from(dt.utc_offset_secs))
    })
}

fn month_index(month: u8) -> usize {
    usize::from(month.clamp(1, 12) - 1)
}

fn push_text(
    out: &mut String,
    text: &str,
    case_mod: CaseMod,
    width: Option<usize>,
    pad: PadStyle,
    limit: usize,
) {
    let transformed: String;
    let slice = match case_mod {
        CaseMod::Normal => text,
        CaseMod::Upper => {
            transformed = text.to_uppercase();
            &transformed
        }
        CaseMod::Swap => {
            transformed = text
                .chars()
                .flat_map(|ch| {
                    if ch.is_uppercase() {
                        ch.to_lowercase().collect::<Vec<_>>()
                    } else {
                        ch.to_uppercase().collect::<Vec<_>>()
                    }
                })
                .collect();
            &transformed
        }
    };
    if let Some(w) = width {
        let count = slice.chars().count();
        if count < w {
            let fill = if pad == PadStyle::Zero { '0' } else { ' ' };
            let padding = (w - count).min(limit.saturating_sub(out.len()));
            for _ in 0..padding {
                out.push(fill);
            }
        }
    }
    push_bounded_str(out, slice, limit);
}

fn push_int(
    out: &mut String,
    value: i64,
    default_width: usize,
    default_fill: u8,
    pad: PadStyle,
    explicit_width: Option<usize>,
    limit: usize,
) {
    if out.len() >= limit {
        return;
    }
    let negative = value < 0;
    let digits = value.unsigned_abs().to_string();
    let target_width = match (pad, explicit_width) {
        (PadStyle::None, None) => 0,
        (_, Some(w)) => w,
        (_, None) => default_width,
    };
    let fill = match pad {
        PadStyle::Space => ' ',
        PadStyle::Zero => '0',
        PadStyle::None => ' ',
        PadStyle::Default => default_fill as char,
    };
    let total_len = digits.len() + usize::from(negative);
    if target_width > total_len {
        let padding = target_width - total_len;
        if fill == '0' {
            if negative {
                push_bounded_str(out, "-", limit);
            }
            let capped = padding.min(limit.saturating_sub(out.len()));
            for _ in 0..capped {
                out.push('0');
            }
            push_bounded_str(out, &digits, limit);
            return;
        }
        let capped = padding.min(limit.saturating_sub(out.len()));
        for _ in 0..capped {
            out.push(fill);
        }
    }
    if negative {
        push_bounded_str(out, "-", limit);
    }
    push_bounded_str(out, &digits, limit);
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_year(year: i64) -> i64 {
    if is_leap_year(year) { 366 } else { 365 }
}

/// Converts days since Unix epoch `1970-01-01` to `(year, month 1..=12, day 1..=31, yearday 1..=366)`.
fn civil_from_days(days_since_epoch: i64) -> (i32, u8, u8, u16) {
    let z = days_since_epoch.saturating_add(719_468);
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era.saturating_mul(400);
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    if m <= 2 {
        y = y.saturating_add(1);
    }
    let yday = day_of_year(y, m, d);
    let year_i32 = y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    (year_i32, m, d, yday)
}

/// Converts Gregorian `(year, month 1..=12, day 1..=31)` to days since `1970-01-01`.
fn days_from_civil(year: i64, month: u8, day: u8) -> i64 {
    let y = year.saturating_sub(i64::from(month <= 2));
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era.saturating_mul(146_097)
        .saturating_add(doe as i64)
        .saturating_sub(719_468)
}

fn day_of_year(year: i64, month: u8, day: u8) -> u16 {
    const CUMULATIVE: [u16; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let idx = month_index(month);
    let leap = u16::from(month > 2 && is_leap_year(year));
    CUMULATIVE[idx] + leap + u16::from(day)
}

/// Computes `(iso_week_year, iso_week_number)` per ISO 8601.
fn iso_week_year(dt: &DateTimeParts) -> (i64, u8) {
    let year = i64::from(dt.year);
    let iso_wday = if dt.weekday == 0 {
        7
    } else {
        i64::from(dt.weekday)
    };
    let yday = i64::from(dt.yearday);
    let raw_week = (yday - iso_wday + 10) / 7;
    if raw_week < 1 {
        let prev_year = year - 1;
        let last_day = days_from_civil(prev_year, 12, 31);
        let prev_wday = ((last_day + 4).rem_euclid(7)) as u8;
        let prev_iso_wday = if prev_wday == 0 {
            7
        } else {
            i64::from(prev_wday)
        };
        let prev_weeks = (days_in_year(prev_year) - prev_iso_wday + 10) / 7;
        (prev_year, prev_weeks as u8)
    } else {
        let last_day = days_from_civil(year, 12, 31);
        let end_wday = ((last_day + 4).rem_euclid(7)) as u8;
        let end_iso_wday = if end_wday == 0 {
            7
        } else {
            i64::from(end_wday)
        };
        let max_weeks = (days_in_year(year) - end_iso_wday + 10) / 7;
        if raw_week > max_weeks {
            (year + 1, 1)
        } else {
            (year, raw_week as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_65_cli_locales_have_unique_codes_and_round_trip() {
        assert_eq!(Locale::ALL.len(), 65);
        let mut codes = HashSet::new();
        for &locale in Locale::ALL {
            assert!(
                codes.insert(locale.code()),
                "duplicate code {}",
                locale.code()
            );
            assert!(!locale.native_name().is_empty());
            assert_eq!(Locale::parse(locale.code()), Some(locale));
            assert_eq!(locale.code().parse::<Locale>().unwrap(), locale);
            assert_eq!(locale.to_string(), locale.code());
            let time_locale: TimeLocale = locale.into();
            assert_eq!(time_locale.message_locale(), locale);
            assert_eq!(time_locale.time_data(), locale.time_data());
        }
    }

    #[test]
    fn all_73_time_locales_have_unique_codes_and_round_trip() {
        assert_eq!(TimeLocale::ALL.len(), 73);
        let mut codes = HashSet::new();
        for &locale in TimeLocale::ALL {
            assert!(
                codes.insert(locale.code()),
                "duplicate code {}",
                locale.code()
            );
            assert!(!locale.native_name().is_empty());
            assert_eq!(TimeLocale::parse(locale.code()), Some(locale));
            assert_eq!(locale.code().parse::<TimeLocale>().unwrap(), locale);
            assert_eq!(locale.to_string(), locale.code());
        }
    }

    #[test]
    fn parse_handles_posix_bcp47_regional_and_cli_fallbacks() {
        let cli_cases = [
            ("C", Some(Locale::En)),
            ("POSIX", Some(Locale::En)),
            ("C.UTF-8", Some(Locale::En)),
            ("en_US.UTF-8", Some(Locale::En)),
            ("en-GB", Some(Locale::En)),
            ("de_DE.UTF-8", Some(Locale::De)),
            ("de_DE@euro", Some(Locale::De)),
            ("de_AT.ISO-8859-1", Some(Locale::De)),
            ("es_ES.UTF-8", Some(Locale::Es)),
            ("es-MX", Some(Locale::Es)),
            ("fr_FR.UTF-8", Some(Locale::Fr)),
            ("fr-CA", Some(Locale::Fr)),
            ("fr-MA", Some(Locale::Fr)),
            ("fr-SN", Some(Locale::Fr)),
            ("it_IT.UTF-8", Some(Locale::It)),
            ("pt_BR.UTF-8", Some(Locale::PtBr)),
            ("pt-PT", Some(Locale::PtPt)),
            ("pt_PT.UTF-8", Some(Locale::PtPt)),
            ("pt", Some(Locale::PtBr)),
            ("nl_NL.UTF-8", Some(Locale::Nl)),
            ("ru_RU.UTF-8", Some(Locale::Ru)),
            ("uk_UA.UTF-8", Some(Locale::Uk)),
            ("ja_JP.UTF-8", Some(Locale::Ja)),
            ("ko_KR.UTF-8", Some(Locale::Ko)),
            ("zh_CN.UTF-8", Some(Locale::ZhCn)),
            ("zh-Hans-CN", Some(Locale::ZhCn)),
            ("zh_SG", Some(Locale::ZhCn)),
            ("zh", Some(Locale::ZhCn)),
            ("zh_TW.UTF-8", Some(Locale::ZhTw)),
            ("zh_HK.UTF-8", Some(Locale::ZhTw)),
            ("zh-Hant", Some(Locale::ZhTw)),
            ("ar_SA.UTF-8", Some(Locale::Ar)),
            ("ar-EG", Some(Locale::Ar)),
            ("ar-MA", Some(Locale::Ar)),
            ("hi_IN.UTF-8", Some(Locale::Hi)),
            ("pl_PL.UTF-8", Some(Locale::Pl)),
            ("tr_TR.UTF-8", Some(Locale::Tr)),
            ("sv_SE.UTF-8", Some(Locale::Sv)),
            ("vi_VN.UTF-8", Some(Locale::Vi)),
            ("id_ID.UTF-8", Some(Locale::Id)),
            ("in_ID.UTF-8", Some(Locale::Id)),
            ("", None),
            ("   ", None),
            ("xx_XX.UTF-8", None),
        ];
        for (input, expected) in cli_cases {
            assert_eq!(Locale::parse(input), expected, "cli input={input:?}");
        }
        assert_eq!(Locale::from_posix_env(""), Locale::En);
        assert_eq!(Locale::from_posix_env("xx_XX"), Locale::En);
        assert_eq!(Locale::from_posix_env("ja_JP.UTF-8"), Locale::Ja);

        let time_cases = [
            ("C", Some(TimeLocale::En)),
            ("POSIX", Some(TimeLocale::En)),
            ("en_US.UTF-8", Some(TimeLocale::En)),
            ("en_GB.UTF-8", Some(TimeLocale::EnGb)),
            ("en-GB", Some(TimeLocale::EnGb)),
            ("ar_EG.UTF-8", Some(TimeLocale::ArEg)),
            ("ar_MA.UTF-8", Some(TimeLocale::ArMa)),
            ("ar_SA.UTF-8", Some(TimeLocale::ArSa)),
            ("ar_JO.UTF-8", Some(TimeLocale::Ar)),
            ("es_MX.UTF-8", Some(TimeLocale::EsMx)),
            ("es_ES.UTF-8", Some(TimeLocale::Es)),
            ("fr_CA.UTF-8", Some(TimeLocale::FrCa)),
            ("fr_MA.UTF-8", Some(TimeLocale::FrMa)),
            ("fr_SN.UTF-8", Some(TimeLocale::FrSn)),
            ("fr_FR.UTF-8", Some(TimeLocale::Fr)),
            ("pt_PT.UTF-8", Some(TimeLocale::PtPt)),
            ("pt_BR.UTF-8", Some(TimeLocale::PtBr)),
            ("af_ZA.UTF-8", Some(TimeLocale::AfZa)),
            ("am_ET.UTF-8", Some(TimeLocale::AmEt)),
            ("bg_BG.UTF-8", Some(TimeLocale::BgBg)),
            ("bn_BD.UTF-8", Some(TimeLocale::BnBd)),
            ("el_GR.UTF-8", Some(TimeLocale::ElGr)),
            ("fa_IR.UTF-8", Some(TimeLocale::FaIr)),
            ("ha_NG.UTF-8", Some(TimeLocale::HaNg)),
            ("he_IL.UTF-8", Some(TimeLocale::HeIl)),
            ("iw_IL.UTF-8", Some(TimeLocale::HeIl)),
            ("ig_NG.UTF-8", Some(TimeLocale::IgNg)),
            ("lv_LV.UTF-8", Some(TimeLocale::LvLv)),
            ("mg_MG.UTF-8", Some(TimeLocale::MgMg)),
            ("mr_IN.UTF-8", Some(TimeLocale::MrIn)),
            ("rw_RW.UTF-8", Some(TimeLocale::RwRw)),
            ("so_SO.UTF-8", Some(TimeLocale::SoSo)),
            ("sw_KE.UTF-8", Some(TimeLocale::SwKe)),
            ("ta_IN.UTF-8", Some(TimeLocale::TaIn)),
            ("te_IN.UTF-8", Some(TimeLocale::TeIn)),
            ("th_TH.UTF-8", Some(TimeLocale::ThTh)),
            ("ur_PK.UTF-8", Some(TimeLocale::UrPk)),
            ("xh_ZA.UTF-8", Some(TimeLocale::XhZa)),
            ("yo_NG.UTF-8", Some(TimeLocale::YoNg)),
            ("zu_ZA.UTF-8", Some(TimeLocale::ZuZa)),
            ("xx_XX.UTF-8", None),
        ];
        for (input, expected) in time_cases {
            assert_eq!(TimeLocale::parse(input), expected, "time input={input:?}");
        }
        assert_eq!(TimeLocale::from_posix_env("xx_XX"), TimeLocale::En);
    }

    #[test]
    fn utc_timestamp_conversion_and_strftime_en_match_c_locale() {
        // 1_000_000_000 = Sun Sep 9 01:46:40 UTC 2001 (day 252 of year).
        let dt = DateTimeParts::from_utc_timestamp(1_000_000_000);
        assert_eq!((dt.year, dt.month, dt.day), (2001, 9, 9));
        assert_eq!((dt.hour, dt.minute, dt.second), (1, 46, 40));
        assert_eq!(dt.weekday, 0);
        assert_eq!(dt.yearday, 252);
        assert_eq!(
            format_strftime("%a %A %b %B %c", &dt, Locale::En),
            "Sun Sunday Sep September Sun Sep  9 01:46:40 2001"
        );
        assert_eq!(
            format_strftime(
                "%F %T %p %P %z %Z %s %V %G %g %u %w %U %W %%",
                &dt,
                Locale::En
            ),
            "2001-09-09 01:46:40 AM am +0000 UTC 1000000000 36 2001 01 7 0 36 36 %"
        );
        // Epoch 0 = Thu Jan 1 00:00:00 1970.
        let epoch = DateTimeParts::from_utc_timestamp(0);
        assert_eq!(
            format_strftime("%a %Y-%m-%d %H:%M:%S", &epoch, Locale::En),
            "Thu 1970-01-01 00:00:00"
        );
        // Pre-epoch -1 = Wed Dec 31 23:59:59 1969.
        let pre = DateTimeParts::from_utc_timestamp(-1);
        assert_eq!(
            format_strftime("%a %Y-%m-%d %H:%M:%S", &pre, Locale::En),
            "Wed 1969-12-31 23:59:59"
        );
    }

    #[test]
    fn all_73_time_tables_are_complete_and_format_cleanly() {
        let dt = DateTimeParts::from_utc_timestamp(1_000_000_000);
        for &locale in TimeLocale::ALL {
            let td = locale.time_data();
            assert!(td.months_full.iter().all(|s| !s.is_empty()), "{locale}");
            assert!(td.months_abbr.iter().all(|s| !s.is_empty()), "{locale}");
            assert!(td.weekdays_full.iter().all(|s| !s.is_empty()), "{locale}");
            assert!(td.weekdays_abbr.iter().all(|s| !s.is_empty()), "{locale}");
            assert!(!td.am.is_empty() && !td.pm.is_empty(), "{locale}");
            assert!(
                !td.am_lower.is_empty() && !td.pm_lower.is_empty(),
                "{locale}"
            );
            let rendered = format_strftime("%A %a %B %b %p %P | %c | %x | %X | %r", &dt, locale);
            assert!(!rendered.is_empty(), "{locale}");
            assert!(
                !rendered.contains('%'),
                "unexpanded specifier in {locale}: {rendered}"
            );
            // Verify UTF-8-safe capacity truncation.
            let truncated = format_strftime_bytes("%A %B %c", &dt, locale, 7);
            assert!(truncated.len() <= 7);
            assert!(std::str::from_utf8(&truncated).is_ok());
        }
        // Spot-check distinct regional and script fidelity.
        assert_eq!(format_strftime("%x", &dt, TimeLocale::EnGb), "09/09/2001");
        assert_eq!(format_strftime("%x", &dt, TimeLocale::FrCa), "2001-09-09");
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::ArMa),
            "الأحد شتنبر"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::ArEg),
            "الأحد سبتمبر"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::FaIr),
            "یکشنبه سپتامبر"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::HeIl),
            "יום ראשון ספטמבר"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::ElGr),
            "Κυριακή Σεπτέμβριος"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::ThTh),
            "วันอาทิตย์ กันยายน"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::YoNg),
            "Ọjọ́ Àìkú Owewe"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::AmEt),
            "እሑድ ሴፕቴምበር"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::BnBd),
            "রবিবার সেপ্টেম্বর"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::TaIn),
            "ஞாயிறு செப்டம்பர்"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::TeIn),
            "ఆదివారం సెప్టెంబర్"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::UrPk),
            "اتوار ستمبر"
        );
        // CLDR 49.0.0 spot checks for the locales added with the 64 message locales.
        assert_eq!(
            format_strftime("%A %B %x", &dt, TimeLocale::CsCz),
            "neděle září 09.09.2001"
        );
        assert_eq!(
            format_strftime("%x %X", &dt, TimeLocale::DaDk),
            "09.09.2001 01.46.40"
        );
        assert_eq!(
            format_strftime("%x", &dt, TimeLocale::HuHu),
            "2001. 09. 09."
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::SrRs),
            "недеља септембар"
        );
        assert_eq!(format_strftime("%x", &dt, TimeLocale::LtLt), "2001-09-09");
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::KaGe),
            "კვირა სექტემბერი"
        );
        assert_eq!(
            format_strftime("%x %X", &dt, TimeLocale::FilPh),
            "09/09/2001 01:46:40 AM"
        );
        assert_eq!(
            format_strftime("%A %B", &dt, TimeLocale::PaIn),
            "ਐਤਵਾਰ ਸਤੰਬਰ"
        );
        assert_eq!(
            format_strftime("%A %B %x", &dt, TimeLocale::BsBa),
            "nedjelja septembar 09. 09. 2001."
        );
    }

    #[test]
    fn new_message_and_time_locales_parse_and_round_trip() {
        let time_cases = [
            (
                "cs_CZ.UTF-8",
                TimeLocale::CsCz,
                "cs-CZ",
                "Čeština",
                Locale::Cs,
            ),
            ("da_DK", TimeLocale::DaDk, "da-DK", "Dansk", Locale::Da),
            ("fi-FI", TimeLocale::FiFi, "fi-FI", "Suomi", Locale::Fi),
            (
                "hu_HU.UTF-8",
                TimeLocale::HuHu,
                "hu-HU",
                "Magyar",
                Locale::Hu,
            ),
            (
                "ro_RO.UTF-8",
                TimeLocale::RoRo,
                "ro-RO",
                "Română",
                Locale::Ro,
            ),
            (
                "sk_SK.UTF-8",
                TimeLocale::SkSk,
                "sk-SK",
                "Slovenčina",
                Locale::Sk,
            ),
            (
                "nb_NO",
                TimeLocale::NbNo,
                "nb-NO",
                "Norsk bokmål",
                Locale::Nb,
            ),
            (
                "no_NO.UTF-8",
                TimeLocale::NbNo,
                "nb-NO",
                "Norsk bokmål",
                Locale::Nb,
            ),
            ("no", TimeLocale::NbNo, "nb-NO", "Norsk bokmål", Locale::Nb),
            (
                "ca_ES@valencia",
                TimeLocale::CaEs,
                "ca-ES",
                "Català",
                Locale::Ca,
            ),
            (
                "hr_HR.UTF-8",
                TimeLocale::HrHr,
                "hr-HR",
                "Hrvatski",
                Locale::Hr,
            ),
            (
                "sr_RS.UTF-8",
                TimeLocale::SrRs,
                "sr-RS",
                "Српски",
                Locale::Sr,
            ),
            (
                "sr_RS@latin",
                TimeLocale::SrRs,
                "sr-RS",
                "Српски",
                Locale::Sr,
            ),
            (
                "sr-Latn-RS",
                TimeLocale::SrRs,
                "sr-RS",
                "Српски",
                Locale::Sr,
            ),
            (
                "sl_SI.UTF-8",
                TimeLocale::SlSi,
                "sl-SI",
                "Slovenščina",
                Locale::Sl,
            ),
            (
                "lt_LT.UTF-8",
                TimeLocale::LtLt,
                "lt-LT",
                "Lietuvių",
                Locale::Lt,
            ),
            (
                "et_EE.UTF-8",
                TimeLocale::EtEe,
                "et-EE",
                "Eesti",
                Locale::Et,
            ),
            (
                "ka_GE.UTF-8",
                TimeLocale::KaGe,
                "ka-GE",
                "ქართული",
                Locale::Ka,
            ),
            (
                "ms_MY.UTF-8",
                TimeLocale::MsMy,
                "ms-MY",
                "Melayu",
                Locale::Ms,
            ),
            (
                "fil_PH.UTF-8",
                TimeLocale::FilPh,
                "fil-PH",
                "Filipino",
                Locale::Fil,
            ),
            (
                "tl_PH.UTF-8",
                TimeLocale::FilPh,
                "fil-PH",
                "Filipino",
                Locale::Fil,
            ),
            (
                "ne_NP.UTF-8",
                TimeLocale::NeNp,
                "ne-NP",
                "नेपाली",
                Locale::Ne,
            ),
            (
                "pa_IN.UTF-8",
                TimeLocale::PaIn,
                "pa-IN",
                "ਪੰਜਾਬੀ",
                Locale::Pa,
            ),
            ("pa-Guru-IN", TimeLocale::PaIn, "pa-IN", "ਪੰਜਾਬੀ", Locale::Pa),
            (
                "gu_IN.UTF-8",
                TimeLocale::GuIn,
                "gu-IN",
                "ગુજરાતી",
                Locale::Gu,
            ),
            ("kn_IN.UTF-8", TimeLocale::KnIn, "kn-IN", "ಕನ್ನಡ", Locale::Kn),
            (
                "ml_IN.UTF-8",
                TimeLocale::MlIn,
                "ml-IN",
                "മലയാളം",
                Locale::Ml,
            ),
            (
                "bs_BA.UTF-8",
                TimeLocale::BsBa,
                "bs-BA",
                "Bosanski",
                Locale::Bs,
            ),
            ("bs", TimeLocale::BsBa, "bs-BA", "Bosanski", Locale::Bs),
            (
                "bs-Latn-BA",
                TimeLocale::BsBa,
                "bs-BA",
                "Bosanski",
                Locale::Bs,
            ),
        ];
        for (input, time, code, name, message) in time_cases {
            assert_eq!(TimeLocale::parse(input), Some(time), "input={input:?}");
            assert_eq!(
                input.parse::<TimeLocale>().unwrap(),
                time,
                "input={input:?}"
            );
            assert_eq!(time.code(), code);
            assert_eq!(time.native_name(), name);
            assert_eq!(TimeLocale::parse(code), Some(time));
            assert_eq!(time.message_locale(), message);
            assert_eq!(TimeLocale::from_cli_locale(message), time);
            assert_eq!(Locale::parse(input), Some(message), "input={input:?}");
            assert_eq!(message.code(), code);
            assert_eq!(message.native_name(), name);
        }

        // Message locales whose LC_TIME table predates them.
        let message_cases = [
            ("af_ZA.UTF-8", Locale::Af, TimeLocale::AfZa),
            ("am_ET", Locale::Am, TimeLocale::AmEt),
            ("ha_NG", Locale::Ha, TimeLocale::HaNg),
            ("ig_NG", Locale::Ig, TimeLocale::IgNg),
            ("mg_MG", Locale::Mg, TimeLocale::MgMg),
            ("rw_RW", Locale::Rw, TimeLocale::RwRw),
            ("so_SO", Locale::So, TimeLocale::SoSo),
            ("sw_KE", Locale::Sw, TimeLocale::SwKe),
            ("sw-TZ", Locale::Sw, TimeLocale::SwKe),
            ("xh_ZA", Locale::Xh, TimeLocale::XhZa),
            ("yo_NG", Locale::Yo, TimeLocale::YoNg),
            ("zu_ZA", Locale::Zu, TimeLocale::ZuZa),
            ("fa_IR", Locale::Fa, TimeLocale::FaIr),
            ("he_IL", Locale::He, TimeLocale::HeIl),
            ("iw_IL.UTF-8", Locale::He, TimeLocale::HeIl),
            ("bn_BD", Locale::Bn, TimeLocale::BnBd),
            ("mr_IN", Locale::Mr, TimeLocale::MrIn),
            ("ta_IN", Locale::Ta, TimeLocale::TaIn),
            ("te_IN", Locale::Te, TimeLocale::TeIn),
            ("th_TH", Locale::Th, TimeLocale::ThTh),
            ("ur_PK", Locale::Ur, TimeLocale::UrPk),
            ("bg_BG", Locale::Bg, TimeLocale::BgBg),
            ("el_GR", Locale::El, TimeLocale::ElGr),
            ("lv_LV", Locale::Lv, TimeLocale::LvLv),
            ("pt_PT.UTF-8", Locale::PtPt, TimeLocale::PtPt),
        ];
        for (input, message, time) in message_cases {
            assert_eq!(Locale::parse(input), Some(message), "input={input:?}");
            assert_eq!(TimeLocale::from_cli_locale(message), time);
            assert_eq!(time.message_locale(), message);
            assert_eq!(message.code(), time.code());
        }

        // Regional LC_TIME variants keep their language's message locale.
        for (time, message) in [
            (TimeLocale::ArEg, Locale::Ar),
            (TimeLocale::ArMa, Locale::Ar),
            (TimeLocale::ArSa, Locale::Ar),
            (TimeLocale::FrCa, Locale::Fr),
            (TimeLocale::FrMa, Locale::Fr),
            (TimeLocale::FrSn, Locale::Fr),
            (TimeLocale::EsMx, Locale::Es),
            (TimeLocale::EnGb, Locale::En),
            (TimeLocale::PtBr, Locale::PtBr),
        ] {
            assert_eq!(time.message_locale(), message, "{time}");
        }
        assert_eq!(Locale::parse("pt"), Some(Locale::PtBr));
        assert_eq!(Locale::parse("nn_NO.UTF-8"), None);
    }

    #[test]
    fn strftime_bounds_huge_widths_and_handles_extreme_years() {
        let dt = DateTimeParts::from_utc_timestamp(67_768_036_191_676_800);
        assert_eq!(dt.year, i32::MAX);
        let min_dt = DateTimeParts {
            year: i32::MIN,
            month: 1,
            day: 1,
            weekday: 0,
            yearday: 1,
            hour: 0,
            minute: 0,
            second: 0,
            utc_offset_secs: 0,
            tz_name: "UTC".into(),
            epoch_secs: None,
        };
        let max_dt = DateTimeParts {
            year: i32::MAX,
            month: 12,
            day: 31,
            weekday: 1,
            yearday: 365,
            ..min_dt.clone()
        };
        assert!(!format_strftime("%G-%V %s", &min_dt, Locale::En).is_empty());
        assert!(!format_strftime("%G-%V %s", &max_dt, Locale::En).is_empty());
        let capped = format_strftime_bytes("%99999999999Y %99999999999A", &dt, Locale::En, 32);
        assert_eq!(capped.len(), 32);
        assert!(capped.iter().all(|&b| b == b'0'));
    }
}
