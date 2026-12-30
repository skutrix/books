//! Which sales tax rate applies at an address, read from what the states publish.
//!
//! Nothing here asks a service. A provider in the server fetches a state's files or its answer, and these functions
//! read them. When what the state says does not settle on one rate, that is the answer, and the owner decides.

use std::collections::{HashMap, HashSet};
use std::io::Read;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::invoices::WHOLE;
use crate::{invalid, CoreError, CoreResult};

/// Code, name, and the number the federal government gave it, which the states' files use.
pub const STATES: &[(&str, &str, u32)] = &[
    ("AL", "Alabama", 1), ("AK", "Alaska", 2), ("AZ", "Arizona", 4), ("AR", "Arkansas", 5), ("CA", "California", 6), ("CO", "Colorado", 8),
    ("CT", "Connecticut", 9), ("DE", "Delaware", 10), ("DC", "District of Columbia", 11), ("FL", "Florida", 12), ("GA", "Georgia", 13),
    ("HI", "Hawaii", 15), ("ID", "Idaho", 16), ("IL", "Illinois", 17), ("IN", "Indiana", 18), ("IA", "Iowa", 19), ("KS", "Kansas", 20),
    ("KY", "Kentucky", 21), ("LA", "Louisiana", 22), ("ME", "Maine", 23), ("MD", "Maryland", 24), ("MA", "Massachusetts", 25),
    ("MI", "Michigan", 26), ("MN", "Minnesota", 27), ("MS", "Mississippi", 28), ("MO", "Missouri", 29), ("MT", "Montana", 30),
    ("NE", "Nebraska", 31), ("NV", "Nevada", 32), ("NH", "New Hampshire", 33), ("NJ", "New Jersey", 34), ("NM", "New Mexico", 35),
    ("NY", "New York", 36), ("NC", "North Carolina", 37), ("ND", "North Dakota", 38), ("OH", "Ohio", 39), ("OK", "Oklahoma", 40),
    ("OR", "Oregon", 41), ("PA", "Pennsylvania", 42), ("RI", "Rhode Island", 44), ("SC", "South Carolina", 45), ("SD", "South Dakota", 46),
    ("TN", "Tennessee", 47), ("TX", "Texas", 48), ("UT", "Utah", 49), ("VT", "Vermont", 50), ("VA", "Virginia", 51), ("WA", "Washington", 53),
    ("WV", "West Virginia", 54), ("WI", "Wisconsin", 55), ("WY", "Wyoming", 56),
];

/// Of the states that can be looked up, those where a seller in the state usually charges the rate at its own address.
const BY_SELLER: &[&str] = &["OH", "TN", "UT"];

pub fn state_name(code: &str) -> Option<&'static str> {
    STATES.iter().find(|s| s.0 == code).map(|s| s.1)
}

/// An address in the United States, as far as a tax rate needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsAddress {
    /// The house number and street. Empty when the address has none, such as a PO box.
    pub street: String,
    pub city: String,
    pub state: &'static str,
    pub zip: String,
    pub plus4: Option<String>,
}

const NO_ADDRESS: &str = "the address should end with the city, state and ZIP code, such as \"Springfield, CA 90001\"";

fn no_address<T>() -> CoreResult<T> {
    invalid(NO_ADDRESS)
}

fn digits(text: &str, count: usize) -> bool {
    text.len() == count && text.bytes().all(|b| b.is_ascii_digit())
}

/// `text` without `end`, when it ends with that as a word of its own.
fn before<'a>(text: &'a str, end: &str) -> Option<&'a str> {
    let at = text.len().checked_sub(end.len())?;
    let (rest, last) = (text.get(..at)?, text.get(at..)?);
    (last.eq_ignore_ascii_case(end) && rest.chars().next_back().is_none_or(|c| !c.is_alphanumeric())).then(|| rest.trim_end_matches([' ', ',']))
}

/// Reads an address that was typed as free text. One whose state or ZIP code is not plain is refused.
pub fn us_address(text: &str) -> CoreResult<UsAddress> {
    let mut lines: Vec<&str> = text.lines().map(|l| l.trim().trim_end_matches(',')).filter(|l| !l.is_empty()).collect();
    for country in ["USA", "U.S.A.", "United States", "United States of America", "US"] {
        if let Some(rest) = lines.last().and_then(|last| before(last, country)) {
            lines.pop();
            if !rest.is_empty() {
                lines.push(rest);
            }
            break;
        }
    }
    let Some(last) = lines.pop() else { return no_address() };
    let (rest, zip) = last.rsplit_once([' ', ',']).unwrap_or(("", last));
    let (zip, plus4) = match zip.split_once('-') {
        Some((zip, plus4)) if digits(plus4, 4) => (zip, Some(plus4.to_string())),
        Some(_) => return no_address(),
        None => (zip, None),
    };
    if !digits(zip, 5) {
        return no_address();
    }
    let rest = rest.trim_end_matches([' ', ',']);
    // The longest name first, so that West Virginia is not read as Virginia.
    let found = STATES.iter().flat_map(|s| [(s.0, s.0), (s.0, s.1)]).filter_map(|(code, word)| before(rest, word).map(|city| (word.len(), code, city))).max();
    let Some((_, state, rest)) = found else { return no_address() };
    let city = match rest.rsplit_once(',') {
        Some((street, city)) => {
            lines.push(street);
            city.trim()
        }
        None if rest.is_empty() => lines.pop().unwrap_or_default(),
        // On one line without commas, nothing says where the street ends.
        None if lines.is_empty() && rest.starts_with(|c: char| c.is_ascii_digit()) => return no_address(),
        None => rest,
    };
    if city.is_empty() {
        return no_address();
    }
    let street = lines.iter().flat_map(|l| l.split(',')).map(str::trim).find(|part| part.split_once(' ').is_some_and(|(number, _)| number.bytes().all(|b| b.is_ascii_digit())));
    Ok(UsAddress { street: street.unwrap_or_default().to_string(), city: city.to_string(), state, zip: zip.to_string(), plus4 })
}

/// The address whose rate applies to a sale, and what the owner should know about that choice.
pub fn rated_at<'a>(customer: &'a UsAddress, seller: Option<&'a UsAddress>) -> (&'a UsAddress, Option<String>) {
    let name = state_name(customer.state).unwrap_or(customer.state);
    match seller.filter(|s| s.state == customer.state) {
        Some(own) if BY_SELLER.contains(&own.state) => (own, Some(format!("This is the rate at your own address, because sellers in {name} usually charge that one for sales within the state."))),
        Some(own) if own.state == "CA" => (customer, Some("This is the rate at the customer's address. Sellers in California usually charge the city and county part by their own address.".into())),
        _ => (customer, None),
    }
}

/// How closely the state's records fit the address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Matched {
    Address,
    /// The ZIP code with its four further digits.
    ZipPlus4,
    Zip,
}

/// What one authority adds to a rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatePart {
    pub name: String,
    pub rate_ppm: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundRate {
    /// Parts per million: 88750 is 8.875%. Zero where there is no sales tax.
    pub rate_ppm: i64,
    pub matched: Matched,
    /// What it is made of, where the source says so.
    pub parts: Vec<RatePart>,
    /// What the owner should check, in words for them.
    pub notes: Vec<String>,
}

/// What something is for sales tax. States tax some kinds and not others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaxCategory {
    Goods,
    Food,
    Clothing,
    Software,
    Digital,
    Services,
    Shipping,
    /// Nowhere taxed, as the owner says.
    Untaxed,
}

impl TaxCategory {
    pub const ALL: [TaxCategory; 8] = [Self::Goods, Self::Food, Self::Clothing, Self::Software, Self::Digital, Self::Services, Self::Shipping, Self::Untaxed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Goods => "goods",
            Self::Food => "food",
            Self::Clothing => "clothing",
            Self::Software => "software",
            Self::Digital => "digital",
            Self::Services => "services",
            Self::Shipping => "shipping",
            Self::Untaxed => "untaxed",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Goods => "Physical goods",
            Self::Food => "Food and groceries",
            Self::Clothing => "Clothing",
            Self::Software => "Software, downloaded or used online",
            Self::Digital => "E-books, music, video and other downloads",
            Self::Services => "Services and custom work",
            Self::Shipping => "Shipping and handling",
            Self::Untaxed => "Never taxed",
        }
    }

    pub fn parse(text: &str) -> CoreResult<Self> {
        match Self::ALL.into_iter().find(|c| c.as_str() == text) {
            Some(category) => Ok(category),
            None => invalid(format!("{text:?} is not a tax category; use one of {}", Self::ALL.map(Self::as_str).join(", "))),
        }
    }

    /// Whether it is taxed in a state: what the owner answered, or else what holds everywhere. `None` when that
    /// differs by state and the owner has not said. Every state with a sales tax taxes goods in general.
    pub fn taxed(self, answered: Option<bool>) -> Option<bool> {
        match self {
            Self::Untaxed => Some(false),
            Self::Goods => Some(answered.unwrap_or(true)),
            _ => answered,
        }
    }
}

/// What a state has published about a category, where it helps the owner to answer. It never answers for them.
pub fn taxed_note(state: &str, category: TaxCategory) -> Option<&'static str> {
    match (state, category) {
        ("CA", TaxCategory::Software) => Some("California taxes ready-made software from January 1, 2027, downloaded or used online, and not before. Custom software is not taxed."),
        ("CA", TaxCategory::Digital) => Some("California's 2027 tax on digital products leaves out e-books, music, video and most games."),
        _ => None,
    }
}

/// Where a sale is taxed, before asking what is sold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sale {
    /// The company looks up no state's rates, so the products say which tax they have.
    NotLookedUp,
    /// The customer pays no sales tax.
    Exempt,
    /// In a state the owner has not added.
    Elsewhere(&'static str),
    /// The customer's address does not say.
    Unclear(String),
    At { address: UsAddress, seller_within: Option<bool>, note: Option<String> },
}

/// `states` are the ones the owner collects sales tax in.
pub fn sale(exempt: bool, customer: &str, seller: &str, states: &[String]) -> Sale {
    if exempt {
        return Sale::Exempt;
    }
    if states.is_empty() {
        return Sale::NotLookedUp;
    }
    let theirs = match us_address(customer) {
        Ok(address) => address,
        Err(CoreError::Invalid(why)) => return Sale::Unclear(why),
        Err(e) => return Sale::Unclear(e.to_string()),
    };
    if !states.iter().any(|s| s == theirs.state) {
        return Sale::Elsewhere(state_name(theirs.state).unwrap_or(theirs.state));
    }
    let own = us_address(seller).ok();
    let (address, note) = rated_at(&theirs, own.as_ref());
    Sale::At { address: address.clone(), seller_within: own.as_ref().map(|o| o.state == address.state), note }
}

/// What a rate that was looked up is remembered by. Rates change at the start of a month at the earliest.
pub fn rate_key(address: &UsAddress, seller_within: Option<bool>, day: NaiveDate) -> String {
    let within = match seller_within {
        Some(true) => "from the state",
        Some(false) => "from outside",
        None => "from somewhere",
    };
    let zip = [Some(address.zip.as_str()), address.plus4.as_deref()].into_iter().flatten().collect::<Vec<_>>().join("-");
    format!("{}, {}, {} {zip}, {within}, {}", address.street, address.city, address.state, day.format("%Y-%m")).to_uppercase()
}

/// The tax of a line the owner left to the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineTax {
    None,
    /// The product's own rate, for a company that looks up nothing.
    OfProduct,
    Rate { rate_ppm: i64, place: String },
    /// It takes an answer first. The line says why.
    Open(String),
}

/// What an open line says when only the rate is missing, so that looking it up is all it takes.
pub const RATE_MISSING: &str = "the rate at the customer's address has not been found yet";

/// Settles a line's tax: the category and the state say whether it is taxed, and the address says how much.
/// Whatever is missing is asked for, and never counted as no tax.
pub fn line_tax(sale: &Sale, category: Option<TaxCategory>, answered: Option<bool>, product_has_rate: bool, found: Option<&FoundRate>) -> LineTax {
    if *sale == Sale::Exempt || category == Some(TaxCategory::Untaxed) {
        return LineTax::None;
    }
    let (address, category) = match (sale, category) {
        (Sale::NotLookedUp, _) => return LineTax::OfProduct,
        (Sale::Elsewhere(state), _) if product_has_rate => return LineTax::Open(format!("{state} is not one of the states you look up rates for, and the product has a tax of its own; choose the tax")),
        (Sale::Elsewhere(_), _) | (Sale::Exempt, _) => return LineTax::None,
        (Sale::Unclear(why), _) => return LineTax::Open(format!("the customer's state is not known: {why}")),
        (Sale::At { .. }, None) => return LineTax::Open("say what kind of thing is sold".into()),
        (Sale::At { address, .. }, Some(category)) => (address, category),
    };
    match (category.taxed(answered), found) {
        (Some(false), _) => LineTax::None,
        (None, _) => LineTax::Open(format!("say whether this is taxed in {}: {}", state_name(address.state).unwrap_or(address.state), category.label())),
        (Some(true), None) => LineTax::Open(RATE_MISSING.into()),
        (Some(true), Some(found)) if found.rate_ppm == 0 => LineTax::None,
        (Some(true), Some(found)) => LineTax::Rate { rate_ppm: found.rate_ppm, place: format!("{}, {}", address.city.chars().take(40).collect::<String>(), address.state) },
    }
}

pub fn percent(rate_ppm: i64) -> String {
    let text = format!("{}.{:04}", rate_ppm / 10_000, rate_ppm % 10_000);
    format!("{}%", text.trim_end_matches('0').trim_end_matches('.'))
}

/// A rate written as a decimal fraction, "0.08875", in parts per million.
pub fn rate_from_decimal(text: &str) -> CoreResult<i64> {
    let bad = || CoreError::Invalid(format!("the source gave a tax rate that cannot be read: {:?}", text.chars().take(20).collect::<String>()));
    let (whole, part) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    let written = !whole.is_empty() || !part.is_empty();
    let part = part.trim_end_matches('0');
    if !written || whole.len() > 1 || part.len() > 6 || !(whole.bytes().chain(part.bytes())).all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let ppm = format!("{whole}{part:0<6}").parse::<i64>().map_err(|_| bad())?;
    if ppm > WHOLE {
        return Err(bad());
    }
    Ok(ppm)
}

// ---- The files of the Streamlined Sales Tax states: chapter 5 of their Technology Guide. ----
//
// Neither file has a header. A rate file gives the rate of each authority. A boundary file says, for addresses ("A"),
// ZIP+4 codes ("4") and ZIP codes ("Z"), which authorities tax there.

/// The kind of authority that stands for the state itself in a rate file.
const STATE: &str = "45";
const COUNTY: &str = "00";
/// Cities, towns, villages and other places share one set of codes, so any of these kinds may hold a place's rate.
const PLACES: &[&str] = &["01", "02", "03", "04", "05", "06"];
/// Stands for a district whose kind in the boundary file cannot be one, as in Washington's.
const DISTRICT: &str = "district";

/// The kinds that have a place of their own in a boundary record. Every other kind is a district.
fn is_district(kind: &str) -> bool {
    kind != STATE && kind != COUNTY && !PLACES.contains(&kind)
}

/// An authority: its kind and its code, without the leading zeros that some files drop.
type Authority = (String, String);

fn code(text: &str) -> String {
    text.trim().trim_start_matches('0').to_string()
}

fn kind(text: &str) -> String {
    format!("{:0>2}", text.trim())
}

struct RateRow {
    within_state: i64,
    from_outside: i64,
    begins: String,
    ends: String,
}

/// A state's rate file.
pub struct StateRates {
    state: &'static str,
    rows: HashMap<Authority, Vec<RateRow>>,
}

fn rows_of(file: impl Read) -> csv::Reader<impl Read> {
    csv::ReaderBuilder::new().has_headers(false).flexible(true).from_reader(file)
}

/// A field as text. Names in some files are not UTF-8, and one file begins with a byte order mark.
fn field(record: &csv::ByteRecord, i: usize) -> std::borrow::Cow<'_, str> {
    match String::from_utf8_lossy(record.get(i).unwrap_or_default()) {
        std::borrow::Cow::Borrowed(text) => text.trim_start_matches('\u{feff}').trim().into(),
        std::borrow::Cow::Owned(text) => text.trim().to_string().into(),
    }
}

fn unreadable(state: &str) -> impl Fn(csv::Error) -> CoreError + '_ {
    move |e| CoreError::Invalid(format!("the file of {} could not be read: {e}", state_name(state).unwrap_or(state)))
}

fn numbered(state: &str) -> CoreResult<(&'static str, u32)> {
    match STATES.iter().find(|s| s.0 == state) {
        Some(s) => Ok((s.0, s.2)),
        None => invalid(format!("{state:?} is not a state")),
    }
}

impl StateRates {
    pub fn read(file: impl Read, state: &str) -> CoreResult<StateRates> {
        let (state, number) = numbered(state)?;
        let mut rows: HashMap<Authority, Vec<RateRow>> = HashMap::new();
        for record in rows_of(file).byte_records() {
            let r = record.map_err(unreadable(state))?;
            let at = |i: usize| field(&r, i);
            // Some files end in rows without anything in them.
            if r.iter().all(|f| f.trim_ascii().is_empty()) {
                continue;
            }
            if code(&at(0)) != number.to_string() {
                return invalid(format!("this is not the rate file of {}", state_name(state).unwrap_or(state)));
            }
            let row = RateRow { within_state: rate_from_decimal(&at(3))?, from_outside: rate_from_decimal(&at(4))?, begins: at(7).into(), ends: at(8).into() };
            rows.entry((kind(&at(1)), code(&at(2)))).or_default().push(row);
        }
        Ok(StateRates { state, rows })
    }

    fn of(&self, authority: &Authority, day: &str) -> CoreResult<&RateRow> {
        let of_kind = |fits: &dyn Fn(&str) -> bool| self.rows.iter().filter(|(a, _)| a.1 == authority.1 && fits(&a.0)).flat_map(|(_, rows)| rows).collect::<Vec<_>>();
        let place = authority.0 == PLACES[0];
        let mut found = of_kind(&|k| if place { PLACES.contains(&k) } else { k == authority.0 });
        // Some states give a district's code in the place's column, or another kind than their rate file does.
        if found.is_empty() && (place || authority.0 == DISTRICT) {
            found = of_kind(&is_district);
        }
        found.into_iter().filter(|r| r.begins.as_str() <= day && day <= r.ends.as_str()).max_by(|a, b| a.begins.cmp(&b.begins)).ok_or_else(|| {
            CoreError::Invalid(format!("the files of {} name a local tax without giving its rate, so the rate has to be looked up by hand", state_name(self.state).unwrap_or(self.state)))
        })
    }

    /// The rate of these authorities together. A seller from outside the state may owe fewer of them.
    fn sum(&self, authorities: &[Authority], day: &str, seller_within: Option<bool>) -> CoreResult<(i64, Vec<RatePart>)> {
        let mut parts = Vec::new();
        for authority in authorities {
            let row = self.of(authority, day)?;
            let rate_ppm = match seller_within {
                Some(true) => row.within_state,
                Some(false) => row.from_outside,
                None if row.within_state == row.from_outside => row.within_state,
                None => return invalid("the rate depends on which state you sell from; add your company's address, with its state and ZIP code, in the invoice settings"),
            };
            let name = match authority.0.as_str() {
                STATE => "State",
                COUNTY => "County",
                k if PLACES.contains(&k) => "City",
                _ => "District",
            };
            if rate_ppm > 0 {
                parts.push(RatePart { name: name.into(), rate_ppm });
            }
        }
        Ok((parts.iter().map(|p| p.rate_ppm).sum(), parts))
    }
}

/// Words of a street that are written in full or abbreviated, as the post office shortens them.
const SHORT: &[(&str, &str)] = &[
    ("NORTH", "N"), ("SOUTH", "S"), ("EAST", "E"), ("WEST", "W"), ("NORTHEAST", "NE"), ("NORTHWEST", "NW"), ("SOUTHEAST", "SE"), ("SOUTHWEST", "SW"),
    ("ALLEY", "ALY"), ("AVENUE", "AVE"), ("BOULEVARD", "BLVD"), ("CIRCLE", "CIR"), ("COURT", "CT"), ("COVE", "CV"), ("CROSSING", "XING"), ("DRIVE", "DR"),
    ("EXPRESSWAY", "EXPY"), ("FREEWAY", "FWY"), ("HEIGHTS", "HTS"), ("HIGHWAY", "HWY"), ("HILL", "HL"), ("JUNCTION", "JCT"), ("LANE", "LN"), ("LOOP", "LOOP"),
    ("PARKWAY", "PKWY"), ("PIKE", "PIKE"), ("PLACE", "PL"), ("PLAZA", "PLZ"), ("POINT", "PT"), ("RIDGE", "RDG"), ("ROAD", "RD"), ("SQUARE", "SQ"),
    ("STREET", "ST"), ("TERRACE", "TER"), ("TRAIL", "TRL"), ("TURNPIKE", "TPKE"), ("VALLEY", "VLY"), ("VIEW", "VW"),
];
/// What follows is a place within the building.
const WITHIN: &[&str] = &["STE", "SUITE", "APT", "APARTMENT", "UNIT", "FL", "FLOOR", "BLDG", "BUILDING", "RM", "ROOM"];

fn street_words(text: &str) -> Vec<String> {
    text.to_uppercase()
        .split_whitespace()
        .map(|w| w.trim_matches('.').to_string())
        .take_while(|w| !w.starts_with('#') && !WITHIN.contains(&w.as_str()))
        // "3RD" and "3" are the same street.
        .map(|w| match w.trim_end_matches(|c: char| c.is_ascii_alphabetic()) {
            number if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) && ["ST", "ND", "RD", "TH"].contains(&&w[number.len()..]) => number.to_string(),
            _ => w,
        })
        .map(|w| SHORT.iter().find(|s| s.0 == w).map_or(w, |s| s.1.to_string()))
        .collect()
}

/// Finds the rate at an address in a state's boundary file, on the day of the sale. `seller_within` says whether the
/// seller is in the state, when that is known.
pub fn rate_in_files(boundaries: impl Read, rates: &StateRates, address: &UsAddress, day: NaiveDate, seller_within: Option<bool>) -> CoreResult<FoundRate> {
    let (state, number) = numbered(rates.state)?;
    let day = day.format("%Y%m%d").to_string();
    let zip: u64 = address.zip.parse().or_else(|_| no_address())?;
    let full: Option<u64> = address.plus4.as_ref().and_then(|p| p.parse::<u64>().ok()).map(|p| zip * 10_000 + p);
    let (house, street) = address.street.split_once(' ').map_or((None, Vec::new()), |(n, s)| (n.parse::<u64>().ok(), street_words(s)));
    // The authorities of the records that fit, by how closely they do, and those of every record of the ZIP code.
    let mut fitting: [HashSet<Vec<Authority>>; 3] = Default::default();
    let mut around: HashSet<Vec<Authority>> = HashSet::new();
    let mut reader = rows_of(boundaries);
    let mut r = csv::ByteRecord::new();
    while reader.read_byte_record(&mut r).map_err(unreadable(state))? {
        let at = |i: usize| field(&r, i);
        let n = |i: usize| at(i).parse::<u64>().ok();
        let slot = match at(0).to_ascii_uppercase().as_str() {
            "A" if n(15) == Some(zip) => {
                let words = street_words(&[at(6), at(7), at(8), at(9)].join(" "));
                let side = |h: u64| match at(5).as_ref() {
                    "O" => !h.is_multiple_of(2),
                    "E" => h.is_multiple_of(2),
                    _ => true,
                };
                let here = !street.is_empty() && words == street && house.is_some_and(|h| side(h) && n(3).is_some_and(|low| low <= h) && n(4).is_some_and(|high| h <= high));
                here.then_some(0)
            }
            "4" => {
                let (Some(low), Some(high)) = (n(17), n(19).or(n(17))) else { continue };
                if zip < low || zip > high {
                    continue;
                }
                let (from, to) = (low * 10_000 + n(18).unwrap_or(0), high * 10_000 + n(20).unwrap_or(9_999));
                full.is_some_and(|f| from <= f && f <= to).then_some(1)
            }
            "Z" if n(17).is_some_and(|low| low <= zip) && n(19).or(n(17)).is_some_and(|high| zip <= high) => Some(2),
            _ => continue,
        };
        if at(1).as_ref() > day.as_str() || day.as_str() > at(2).as_ref() {
            continue;
        }
        if code(&at(22)) != number.to_string() {
            return invalid(format!("this is not the boundary file of {}", state_name(state).unwrap_or(state)));
        }
        let mut authorities = Vec::new();
        // The state, the county and the place, each left out where it has no tax of its own; then up to twenty districts.
        for (kind, i) in [(STATE, 23), (COUNTY, 24), (PLACES[0], 25)] {
            if !code(&at(i)).is_empty() {
                authorities.push((kind.to_string(), code(&at(i))));
            }
        }
        for i in (29..89).step_by(3) {
            if !code(&at(i + 1)).is_empty() {
                let given = kind(&at(i + 2));
                authorities.push((if is_district(&given) || PLACES.contains(&given.as_str()) { given } else { DISTRICT.into() }, code(&at(i + 1))));
            }
        }
        if let Some(slot) = slot {
            fitting[slot].insert(authorities.clone());
        }
        around.insert(authorities);
    }
    let name = state_name(state).unwrap_or(state);
    let priced = |sets: &HashSet<Vec<Authority>>| -> CoreResult<Vec<(i64, Vec<RatePart>)>> {
        let mut found: Vec<_> = sets.iter().map(|a| rates.sum(a, &day, seller_within)).collect::<CoreResult<_>>()?;
        found.sort_by_key(|f| f.0);
        Ok(found)
    };
    let [by_address, by_plus4, by_zip] = &fitting;
    for (fits, matched) in [(by_address, Matched::Address), (by_plus4, Matched::ZipPlus4)] {
        let mut found = priced(fits)?;
        if found.first().map(|f| f.0) != found.last().map(|f| f.0) {
            return invalid("the state's files give more than one rate for this address, so the rate has to be looked up by hand");
        }
        if let Some((rate_ppm, parts)) = found.pop() {
            return Ok(FoundRate { rate_ppm, matched, parts, notes: Vec::new() });
        }
    }
    // Only the ZIP code is left to go by. That is enough when everything in it has one rate.
    let everywhere = priced(&around)?;
    let Some((lowest, highest)) = everywhere.first().zip(everywhere.last()) else {
        return invalid(format!("the files of {name} do not have ZIP code {} on that day", address.zip));
    };
    let mixed = lowest.0 != highest.0;
    if mixed && (address.plus4.is_none() || by_zip.is_empty()) {
        return invalid(format!("ZIP code {} has more than one rate, and the files of {name} do not list this street; add the ZIP code's four further digits to the address, as in 12345-6789", address.zip));
    }
    // The states' rule for a ZIP code with several rates, once the four digits did not help, is the lowest of them.
    let (rate_ppm, parts) = if mixed { priced(by_zip)?.swap_remove(0) } else { lowest.clone() };
    let note = mixed.then(|| format!("The files of {name} do not list this address. This is the lowest rate of ZIP code {}, which has more than one.", address.zip));
    Ok(FoundRate { rate_ppm, matched: Matched::Zip, parts, notes: note.into_iter().collect() })
}

// ---- Services of single states. They know the rates of today only. ----

/// Refuses a day in another quarter than today, because rates change from one quarter to the next.
pub fn ensure_current(day: NaiveDate, today: NaiveDate) -> CoreResult<()> {
    let quarter = |d: NaiveDate| (d.year(), d.month0() / 3);
    if quarter(day) != quarter(today) {
        return invalid("this source knows only the rates of the current quarter, and the invoice is dated in another one; choose the rate by hand");
    }
    Ok(())
}

/// What California's rate service answered for an address.
pub fn california(answer: &Value) -> CoreResult<FoundRate> {
    let Some(places) = answer["taxRateInfo"].as_array().filter(|p| !p.is_empty()) else {
        return invalid("California's rate service did not find this address");
    };
    let mut rates: Vec<i64> = places.iter().map(|p| rate_from_decimal(&p["rate"].to_string())).collect::<CoreResult<_>>()?;
    rates.sort();
    rates.dedup();
    let [rate_ppm] = rates[..] else {
        let listed: Vec<String> = rates.iter().map(|r| percent(*r)).collect();
        return invalid(format!("this address is close to where the tax changes, and California gives more than one rate for it: {}. Choose the rate by hand", listed.join(" and ")));
    };
    let sure = answer["geocodeInfo"]["confidence"].as_str().is_some_and(|c| c.eq_ignore_ascii_case("high"));
    let notes = if sure { Vec::new() } else { vec!["California was not certain that it found this exact address. Check that the street and ZIP code are right.".into()] };
    Ok(FoundRate { rate_ppm, matched: Matched::Address, parts: Vec::new(), notes })
}

/// What Washington's address lookup answered: "LocationCode=3406 Rate=0.084 ResultCode=0".
pub fn washington(answer: &str) -> CoreResult<FoundRate> {
    let field = |name: &str| answer.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('='));
    let (matched, note) = match field("ResultCode") {
        Some("0") => (Matched::Address, None),
        Some("2" | "4") => (Matched::Address, Some("Washington corrected the address to find it. Check that the customer's address is right.")),
        Some("1" | "3") => (Matched::ZipPlus4, Some("Washington does not know this street address and went by the ZIP code with its four further digits.")),
        Some("5") => (Matched::Zip, Some("Washington does not know this street address and went by the ZIP code alone, which can have more than one rate.")),
        Some("6") => return invalid("Washington's lookup did not find this address"),
        _ => return invalid("Washington's lookup gave no answer; try again later"),
    };
    let rate_ppm = rate_from_decimal(field("Rate").unwrap_or_default())?;
    if rate_ppm == 0 {
        return invalid("Washington's lookup gave no rate for this address");
    }
    Ok(FoundRate { rate_ppm, matched, parts: Vec::new(), notes: note.map(String::from).into_iter().collect() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn address(text: &str) -> UsAddress {
        us_address(text).unwrap()
    }

    #[test]
    fn an_address_is_read_as_people_write_it() {
        let a = address("Acme Inc\n1 Example St, Suite 200\nSpringfield, UT 84075-5545\nUnited States");
        assert_eq!((a.street.as_str(), a.city.as_str(), a.state, a.zip.as_str(), a.plus4.as_deref()), ("1 Example St", "Springfield", "UT", "84075", Some("5545")));
        let a = address("1 Example St, Springfield, west virginia 25301");
        assert_eq!((a.street.as_str(), a.city.as_str(), a.state), ("1 Example St", "Springfield", "WV"));
        let a = address("PO Box 12\nNew York NY 10001");
        assert_eq!((a.street.as_str(), a.city.as_str(), a.state), ("", "New York", "NY"));
        assert_eq!(address("1 Example St\nSpringfield\nCA, 90001").city, "Springfield");
    }

    #[test]
    fn an_address_without_a_plain_state_and_zip_code_is_refused() {
        for text in ["", "Springfield", "1 Example St\nSpringfield, CA", "Springfield 90001", "Springfield, ZZ 90001", "Springfield, CA 9000", "Springfield, CA 90001-12", "1 Example St Springfield CA 90001", "CA 90001", "Example 12345\nBerlin", "é90001"] {
            assert!(us_address(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_rate_is_read_exactly_or_not_at_all() {
        assert_eq!(rate_from_decimal("0.08875").unwrap(), 88_750);
        assert_eq!(rate_from_decimal(".0500000").unwrap(), 50_000);
        assert_eq!((rate_from_decimal(".00000").unwrap(), rate_from_decimal("1.0").unwrap()), (0, WHOLE));
        for text in ["", ".", "5%", "8.875", "1.01", "-0.05", "0.0000001", "null", "0.05.1"] {
            assert!(rate_from_decimal(text).is_err(), "{text:?}");
        }
        assert_eq!((percent(88_750).as_str(), percent(50_000).as_str(), percent(100_000).as_str()), ("8.875%", "5%", "10%"));
    }

    const RATES: &str = "49,45,49,0.05,0.05,0.03,0.03,20040101,29991231\n49,00,003,0.01,0.01,0.01,0.01,20040101,20261231\n49,00,003,0.02,0.02,0.01,0.01,20270101,29991231\n49,01,11111,0.0125,0.0125,0,0,20040101,29991231\n49,63,ABC,0.0025,0,0,0,20040101,29991231\n";

    /// A boundary record with its first columns, the state's own tax, and what else taxes there.
    fn boundary(first: &str, county: &str, place: &str, district: Option<(&str, &str)>) -> String {
        let mut columns: Vec<String> = first.split(',').map(String::from).collect();
        columns.resize(22, String::new());
        columns.extend(["49", "49", county, place, "", "", ""].map(String::from));
        if let Some((code, kind)) = district {
            columns.extend(["ST", code, kind].map(String::from));
        }
        columns.join(",") + "\n"
    }

    fn boundaries() -> String {
        [
            boundary("A,20100101,29991231,1,99,O,N,EXAMPLE,ST,,,,,,SPRINGFIELD,84075,", "003", "11111", Some(("ABC", "63"))),
            boundary("A,20100101,29991231,2,98,E,N,EXAMPLE,ST,,,,,,SPRINGFIELD,84075,", "003", "11111", None),
            boundary("4,20100101,29991231,,,,,,,,,,,,,,,84075,5000,84075,5999", "003", "11111", None),
            boundary("Z,20100101,29991231,,,,,,,,,,,,,,,84075,,84075,", "003", "", None),
            boundary("Z,20100101,29991231,,,,,,,,,,,,,,,84080,,84089,", "003", "", None),
        ]
        .concat()
    }

    fn look(text: &str, on: &str, within: Option<bool>) -> CoreResult<FoundRate> {
        rate_in_files(boundaries().as_bytes(), &StateRates::read(RATES.as_bytes(), "UT").unwrap(), &address(text), day(on), within)
    }

    #[test]
    fn the_closest_record_decides_the_rate() {
        let odd = look("7 North Example Street, Apt 3\nSpringfield, UT 84075", "2026-05-01", Some(true)).unwrap();
        assert_eq!((odd.rate_ppm, odd.matched, odd.notes.len()), (75_000, Matched::Address, 0));
        assert_eq!(odd.parts.iter().map(|p| (p.name.as_str(), p.rate_ppm)).collect::<Vec<_>>(), [("State", 50_000), ("County", 10_000), ("City", 12_500), ("District", 2_500)]);
        assert_eq!(look("8 N Example St\nSpringfield, UT 84075", "2026-05-01", Some(true)).unwrap().rate_ppm, 72_500);
        let plus4 = look("1 Other Rd\nSpringfield, UT 84075-5545", "2026-05-01", Some(true)).unwrap();
        assert_eq!((plus4.rate_ppm, plus4.matched), (72_500, Matched::ZipPlus4));
    }

    #[test]
    fn a_zip_code_with_several_rates_is_not_enough() {
        let refused = look("1 Other Rd\nSpringfield, UT 84075", "2026-05-01", Some(true)).unwrap_err().to_string();
        assert!(refused.contains("four further digits"), "{refused}");
        let unsure = look("1 Other Rd\nSpringfield, UT 84075-1000", "2026-05-01", Some(true)).unwrap();
        assert_eq!((unsure.rate_ppm, unsure.matched, unsure.notes.len()), (60_000, Matched::Zip, 1));
        let sure = look("1 Other Rd\nSpringfield, UT 84085", "2026-05-01", Some(true)).unwrap();
        assert_eq!((sure.rate_ppm, sure.notes.len()), (60_000, 0));
    }

    #[test]
    fn what_states_write_their_own_way_is_understood() {
        let on = |rates: &str, boundaries: &[u8], text: &str| rate_in_files(boundaries, &StateRates::read(rates.as_bytes(), "UT").unwrap(), &address(text), day("2026-05-01"), None).map(|f| (f.rate_ppm, f.matched));
        let state = "49,45,49,.05,.05,.0,.0,20040101,29991231\n,,,,,,,,\n";
        // A byte order mark, a kind of record in small letters, a name that is not UTF-8, and numbers without "rd".
        let mut file = "\u{feff}".as_bytes().to_vec();
        file.extend(boundary("z,20100101,29991231,,,,,,,,,,,,,,,84085,,84085,", "", "", None).bytes());
        file.extend(boundary("A,20100101,29991231,1,99,B,,3,AVE,,,,,,CA#ON,84075,", "", "", None).bytes().map(|b| if b == b'#' { 0xd1 } else { b }));
        assert_eq!(on(state, &file, "Springfield, UT 84085").unwrap(), (50_000, Matched::Zip));
        assert_eq!(on(state, &file, "7 3rd Avenue\nSpringfield, UT 84075").unwrap(), (50_000, Matched::Address));
        // A district in the place's column, and one whose kind says it is the state.
        let rates = format!("{state}49,69,02290,0.02,0.02,0,0,20040101,29991231\n49,63,L1723,0.03,0.03,0,0,20040101,29991231\n");
        let zip = "Z,20100101,29991231,,,,,,,,,,,,,,,84075,,84075,";
        assert_eq!(on(&rates, boundary(zip, "", "02290", None).as_bytes(), "Springfield, UT 84075").unwrap().0, 70_000);
        assert_eq!(on(&rates, boundary(zip, "", "", Some(("L1723", "45"))).as_bytes(), "Springfield, UT 84075").unwrap().0, 80_000);
    }

    #[test]
    fn a_zip_code_known_only_by_its_addresses_needs_them_to_agree() {
        let rates = StateRates::read(RATES.as_bytes(), "UT").unwrap();
        let row = |low: u32, place: &str| boundary(&format!("A,20100101,29991231,{low},{},B,,EXAMPLE,ST,,,,,,,84075,", low + 8), "003", place, None);
        let look = |file: String| rate_in_files(file.as_bytes(), &rates, &address("1 Other Rd\nSpringfield, UT 84075"), day("2026-05-01"), Some(true));
        assert_eq!(look(row(1, "") + &row(11, "")).unwrap().rate_ppm, 60_000);
        let refused = look(row(1, "") + &row(11, "11111")).unwrap_err().to_string();
        assert!(refused.contains("more than one rate"), "{refused}");
    }

    #[test]
    fn the_rate_is_that_of_the_day_and_of_the_seller() {
        assert_eq!(look("Springfield, UT 84085", "2027-01-01", Some(true)).unwrap().rate_ppm, 70_000);
        let street = "7 N Example St\nSpringfield, UT 84075";
        assert_eq!(look(street, "2026-05-01", Some(false)).unwrap().rate_ppm, 72_500);
        assert!(look(street, "2026-05-01", None).is_err(), "the district taxes only sellers in the state");
        assert_eq!(look("Springfield, UT 84085", "2026-05-01", None).unwrap().rate_ppm, 60_000);
    }

    #[test]
    fn files_that_do_not_settle_it_are_not_guessed_from() {
        assert!(look("Springfield, UT 84999", "2026-05-01", Some(true)).is_err(), "an unknown ZIP code");
        assert!(look("Springfield, UT 84085", "2009-12-31", Some(true)).is_err(), "a day before the records begin");
        let rates = StateRates::read(RATES.as_bytes(), "UT").unwrap();
        let at = address("1 Example St\nSpringfield, UT 84075");
        let on = day("2026-05-01");
        let no_rate = boundary("Z,20100101,29991231,,,,,,,,,,,,,,,84075,,84075,", "003", "22222", None);
        assert!(rate_in_files(no_rate.as_bytes(), &rates, &at, on, Some(true)).is_err(), "a city whose rate is missing");
        let row = "A,20100101,29991231,1,99,B,,EXAMPLE,ST,,,,,,,84075,";
        let twice = boundary(row, "003", "", None) + &boundary(row, "003", "11111", None);
        assert!(rate_in_files(twice.as_bytes(), &rates, &at, on, Some(true)).is_err(), "two rates for one address");
        assert!(StateRates::read(RATES.as_bytes(), "OH").is_err(), "another state's file");
        assert!(StateRates::read("<html>".as_bytes(), "UT").is_err());
    }

    #[test]
    fn some_states_go_by_the_sellers_address() {
        let (ohio, other_ohio, utah) = (address("Springfield, OH 43001"), address("Shelbyville, OH 43002"), address("Springfield, UT 84075"));
        assert_eq!(rated_at(&ohio, Some(&other_ohio)).0, &other_ohio);
        assert_eq!(rated_at(&ohio, Some(&utah)), (&ohio, None));
        assert_eq!(rated_at(&ohio, None), (&ohio, None));
    }

    #[test]
    fn california_answers_with_one_rate_or_none() {
        let place = |rate: f64| json!({ "rate": rate, "jurisdiction": "SPRINGFIELD", "city": "SPRINGFIELD", "county": "EXAMPLE", "tac": "000000000000" });
        let answer = |places: Vec<Value>, confidence: &str| json!({ "taxRateInfo": places, "geocodeInfo": { "confidence": confidence } });
        let found = california(&answer(vec![place(0.0875), place(0.0875)], "High")).unwrap();
        assert_eq!((found.rate_ppm, found.notes.len()), (87_500, 0));
        assert_eq!(california(&answer(vec![place(0.0875)], "Low")).unwrap().notes.len(), 1);
        let near = california(&answer(vec![place(0.0875), place(0.095)], "High")).unwrap_err().to_string();
        assert!(near.contains("8.75% and 9.5%"), "{near}");
        assert!(california(&answer(vec![], "High")).is_err() && california(&json!({ "errors": [] })).is_err());
    }

    #[test]
    fn washington_says_how_it_found_the_address() {
        let found = |code: &str| washington(&format!("LocationCode=3406 Rate=0.084 ResultCode={code}"));
        assert_eq!(found("0").unwrap(), FoundRate { rate_ppm: 84_000, matched: Matched::Address, parts: vec![], notes: vec![] });
        assert_eq!((found("5").unwrap().matched, found("5").unwrap().notes.len()), (Matched::Zip, 1));
        for code in ["6", "7", "9", ""] {
            assert!(found(code).is_err(), "{code:?}");
        }
        assert!(washington("LocationCode=-1 Rate=-1 ResultCode=0").is_err() && washington("<html>").is_err());
    }

    #[test]
    fn a_service_of_today_does_not_answer_for_another_quarter() {
        assert!(ensure_current(day("2026-12-01"), day("2026-12-29")).is_ok());
        assert!(ensure_current(day("2027-01-02"), day("2026-12-29")).is_err());
        assert!(ensure_current(day("2025-12-29"), day("2026-12-29")).is_err());
    }

    #[test]
    fn a_line_is_taxed_only_when_its_category_its_state_and_its_rate_are_known() {
        use TaxCategory::*;
        let states = ["CA".to_string()];
        let there = sale(false, "7 Example St\nSpringfield, CA 90001", "", &states);
        let found = FoundRate { rate_ppm: 87_500, matched: Matched::Address, parts: Vec::new(), notes: Vec::new() };
        let charged = LineTax::Rate { rate_ppm: 87_500, place: "Springfield, CA".into() };
        let open = |tax: LineTax| matches!(tax, LineTax::Open(_));
        assert_eq!(line_tax(&there, Some(Goods), None, false, Some(&found)), charged);
        assert_eq!(line_tax(&there, Some(Goods), Some(false), false, Some(&found)), LineTax::None);
        assert_eq!(line_tax(&there, Some(Services), Some(true), false, Some(&found)), charged);
        assert_eq!(line_tax(&there, Some(Services), Some(false), false, None), LineTax::None);
        assert_eq!(line_tax(&there, Some(Untaxed), None, false, None), LineTax::None);
        for missing in [line_tax(&there, None, None, false, Some(&found)), line_tax(&there, Some(Services), None, false, Some(&found)), line_tax(&there, Some(Goods), None, false, None)] {
            assert!(open(missing.clone()), "{missing:?}");
        }
        // A state that is not collected in, an address that cannot be read, and a customer who pays none.
        let elsewhere = sale(false, "7 Example St\nSpringfield, NV 89001", "", &states);
        assert_eq!(line_tax(&elsewhere, Some(Goods), None, false, None), LineTax::None);
        assert!(open(line_tax(&elsewhere, Some(Goods), None, true, None)));
        assert!(open(line_tax(&sale(false, "Springfield", "", &states), Some(Goods), None, false, None)));
        assert_eq!(line_tax(&sale(true, "Springfield", "", &states), Some(Goods), None, false, None), LineTax::None);
        assert_eq!(line_tax(&sale(false, "Springfield", "", &[]), None, None, true, None), LineTax::OfProduct);
    }

    #[test]
    fn a_rate_is_remembered_for_its_own_address_and_month() {
        let day = |text: &str| text.parse::<NaiveDate>().unwrap();
        let at = us_address("7 Example St\nSpringfield, CA 90001").unwrap();
        let key = rate_key(&at, Some(true), day("2026-03-02"));
        assert_eq!(key, rate_key(&us_address("7 example st, springfield, CA 90001").unwrap(), Some(true), day("2026-03-30")));
        assert_ne!(key, rate_key(&at, Some(true), day("2026-04-01")));
        assert_ne!(key, rate_key(&at, Some(false), day("2026-03-02")));
        assert_ne!(key, rate_key(&us_address("8 Example St\nSpringfield, CA 90001").unwrap(), Some(true), day("2026-03-02")));
    }
}
