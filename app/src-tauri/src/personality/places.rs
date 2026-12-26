//! The cities Settings suggests, each with its state: the state decides which festivals are
//! named, the city which of the lines about a place. Any other place may be typed too; it
//! reaches the chat and has neither.
//!
//! Each also has its middle, for the city Shodh finds itself ([`nearest`]).

/// A state or union territory with a city in [`PLACES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum State {
    AndhraPradesh,
    Assam,
    Bihar,
    Chandigarh,
    Chhattisgarh,
    Delhi,
    Goa,
    Gujarat,
    Haryana,
    HimachalPradesh,
    Jharkhand,
    Karnataka,
    Kerala,
    MadhyaPradesh,
    Maharashtra,
    Odisha,
    Puducherry,
    Punjab,
    Rajasthan,
    TamilNadu,
    Telangana,
    UttarPradesh,
    Uttarakhand,
    WestBengal,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Place {
    pub name: &'static str,
    pub state: State,
    /// Other names people type for it.
    also: &'static [&'static str],
    /// Its middle: latitude and longitude, in degrees.
    middle: (f64, f64),
}

const fn place(
    name: &'static str,
    state: State,
    also: &'static [&'static str],
    middle: (f64, f64),
) -> Place {
    Place {
        name,
        state,
        also,
        middle,
    }
}

/// Parts of Delhi whose middle is nearer to Gurugram's or Noida's than to its own: Dwarka
/// and Badarpur.
const DELHI_TOO: [(f64, f64); 2] = [(28.5920, 77.0460), (28.5150, 77.2950)];

/// How far from a place somebody may be and still be there, in kilometres.
const NEAR_KM: f64 = 40.0;

pub(crate) const PLACES: &[Place] = &[
    place(
        "Ahmedabad",
        State::Gujarat,
        &["Amdavad"],
        (23.0225, 72.5714),
    ),
    place("Amritsar", State::Punjab, &[], (31.6340, 74.8723)),
    place(
        "Bengaluru",
        State::Karnataka,
        &["Bangalore"],
        (12.9716, 77.5946),
    ),
    place("Bhopal", State::MadhyaPradesh, &[], (23.2599, 77.4126)),
    place(
        "Bhubaneswar",
        State::Odisha,
        &["Bhubaneshwar"],
        (20.2961, 85.8245),
    ),
    place("Chandigarh", State::Chandigarh, &[], (30.7333, 76.7794)),
    place("Chennai", State::TamilNadu, &["Madras"], (13.0827, 80.2707)),
    place("Coimbatore", State::TamilNadu, &[], (11.0168, 76.9558)),
    place("Dehradun", State::Uttarakhand, &[], (30.3165, 78.0322)),
    place("Delhi", State::Delhi, &["New Delhi"], (28.6139, 77.2090)),
    place("Gurugram", State::Haryana, &["Gurgaon"], (28.4595, 77.0266)),
    place("Guwahati", State::Assam, &[], (26.1445, 91.7362)),
    place(
        "Hyderabad",
        State::Telangana,
        &["Secunderabad"],
        (17.3850, 78.4867),
    ),
    place("Indore", State::MadhyaPradesh, &[], (22.7196, 75.8577)),
    place("Jaipur", State::Rajasthan, &[], (26.9124, 75.7873)),
    place("Jodhpur", State::Rajasthan, &[], (26.2389, 73.0243)),
    place("Kanpur", State::UttarPradesh, &[], (26.4499, 80.3319)),
    place("Kochi", State::Kerala, &["Cochin"], (9.9312, 76.2673)),
    place(
        "Kolkata",
        State::WestBengal,
        &["Calcutta"],
        (22.5726, 88.3639),
    ),
    place("Lucknow", State::UttarPradesh, &[], (26.8467, 80.9462)),
    place("Ludhiana", State::Punjab, &[], (30.9010, 75.8573)),
    place("Madurai", State::TamilNadu, &[], (9.9252, 78.1198)),
    place(
        "Mangaluru",
        State::Karnataka,
        &["Mangalore"],
        (12.9141, 74.8560),
    ),
    place(
        "Mumbai",
        State::Maharashtra,
        &["Bombay", "Navi Mumbai"],
        (19.0760, 72.8777),
    ),
    place("Mysuru", State::Karnataka, &["Mysore"], (12.2958, 76.6394)),
    place("Nagpur", State::Maharashtra, &[], (21.1458, 79.0882)),
    place("Nashik", State::Maharashtra, &["Nasik"], (19.9975, 73.7898)),
    place(
        "Noida",
        State::UttarPradesh,
        &["Greater Noida"],
        (28.5600, 77.3600),
    ),
    place("Panaji", State::Goa, &["Panjim"], (15.4909, 73.8278)),
    place("Patna", State::Bihar, &[], (25.5941, 85.1376)),
    place(
        "Puducherry",
        State::Puducherry,
        &["Pondicherry"],
        (11.9416, 79.8083),
    ),
    place("Pune", State::Maharashtra, &["Poona"], (18.5204, 73.8567)),
    place("Raipur", State::Chhattisgarh, &[], (21.2514, 81.6296)),
    place("Ranchi", State::Jharkhand, &[], (23.3441, 85.3096)),
    place(
        "Shimla",
        State::HimachalPradesh,
        &["Simla"],
        (31.1048, 77.1734),
    ),
    place("Surat", State::Gujarat, &[], (21.1702, 72.8311)),
    place(
        "Thiruvananthapuram",
        State::Kerala,
        &["Trivandrum"],
        (8.5241, 76.9366),
    ),
    place("Vadodara", State::Gujarat, &["Baroda"], (22.3072, 73.1812)),
    place(
        "Varanasi",
        State::UttarPradesh,
        &["Banaras", "Benares"],
        (25.3176, 82.9739),
    ),
    place("Vijayawada", State::AndhraPradesh, &[], (16.5062, 80.6480)),
    place(
        "Visakhapatnam",
        State::AndhraPradesh,
        &["Vizag"],
        (17.6868, 83.2185),
    ),
];

/// The place `typed` names, however it is spelled there; none for one not in [`PLACES`].
pub(crate) fn find(typed: &str) -> Option<&'static Place> {
    let typed = typed.trim().to_lowercase();
    PLACES.iter().find(|p| {
        std::iter::once(&p.name)
            .chain(p.also)
            .any(|name| name.to_lowercase() == typed)
    })
}

/// The place nearest to a position, none when each is more than [`NEAR_KM`] away.
pub(crate) fn nearest(latitude: f64, longitude: f64) -> Option<&'static Place> {
    let here = (latitude, longitude);
    PLACES
        .iter()
        .map(|p| {
            let parts: &[(f64, f64)] = if p.name == "Delhi" { &DELHI_TOO } else { &[] };
            let away = parts
                .iter()
                .map(|part| km_between(here, *part))
                .fold(km_between(here, p.middle), f64::min);
            (p, away)
        })
        .filter(|(_, away)| *away <= NEAR_KM)
        .min_by(|(_, one), (_, other)| one.total_cmp(other))
        .map(|(p, _)| p)
}

/// The distance along the ground (the haversine formula).
fn km_between(one: (f64, f64), other: (f64, f64)) -> f64 {
    const EARTH_RADIUS_KM: f64 = 6371.0;
    let (from, to) = (one.0.to_radians(), other.0.to_radians());
    let up = ((to - from) / 2.0).sin();
    let across = ((other.1 - one.1).to_radians() / 2.0).sin();
    let a = up * up + from.cos() * to.cos() * across * across;
    2.0 * EARTH_RADIUS_KM * a.sqrt().min(1.0).asin()
}

#[cfg(test)]
pub(crate) fn middle_of(place: &Place) -> (f64, f64) {
    place.middle
}
