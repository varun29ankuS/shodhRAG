//! The cities Settings suggests, each with its state: the state decides which festivals are
//! named, the city which of the lines about a place. Any other place may be typed too; it
//! reaches the chat and has neither.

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

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub name: &'static str,
    pub state: State,
    /// Other names people type for it.
    also: &'static [&'static str],
}

const fn place(name: &'static str, state: State, also: &'static [&'static str]) -> Place {
    Place { name, state, also }
}

pub(crate) const PLACES: &[Place] = &[
    place("Ahmedabad", State::Gujarat, &["Amdavad"]),
    place("Amritsar", State::Punjab, &[]),
    place("Bengaluru", State::Karnataka, &["Bangalore"]),
    place("Bhopal", State::MadhyaPradesh, &[]),
    place("Bhubaneswar", State::Odisha, &["Bhubaneshwar"]),
    place("Chandigarh", State::Chandigarh, &[]),
    place("Chennai", State::TamilNadu, &["Madras"]),
    place("Coimbatore", State::TamilNadu, &[]),
    place("Dehradun", State::Uttarakhand, &[]),
    place("Delhi", State::Delhi, &["New Delhi"]),
    place("Gurugram", State::Haryana, &["Gurgaon"]),
    place("Guwahati", State::Assam, &[]),
    place("Hyderabad", State::Telangana, &["Secunderabad"]),
    place("Indore", State::MadhyaPradesh, &[]),
    place("Jaipur", State::Rajasthan, &[]),
    place("Jodhpur", State::Rajasthan, &[]),
    place("Kanpur", State::UttarPradesh, &[]),
    place("Kochi", State::Kerala, &["Cochin"]),
    place("Kolkata", State::WestBengal, &["Calcutta"]),
    place("Lucknow", State::UttarPradesh, &[]),
    place("Ludhiana", State::Punjab, &[]),
    place("Madurai", State::TamilNadu, &[]),
    place("Mangaluru", State::Karnataka, &["Mangalore"]),
    place("Mumbai", State::Maharashtra, &["Bombay", "Navi Mumbai"]),
    place("Mysuru", State::Karnataka, &["Mysore"]),
    place("Nagpur", State::Maharashtra, &[]),
    place("Nashik", State::Maharashtra, &["Nasik"]),
    place("Noida", State::UttarPradesh, &["Greater Noida"]),
    place("Panaji", State::Goa, &["Panjim"]),
    place("Patna", State::Bihar, &[]),
    place("Puducherry", State::Puducherry, &["Pondicherry"]),
    place("Pune", State::Maharashtra, &["Poona"]),
    place("Raipur", State::Chhattisgarh, &[]),
    place("Ranchi", State::Jharkhand, &[]),
    place("Shimla", State::HimachalPradesh, &["Simla"]),
    place("Surat", State::Gujarat, &[]),
    place("Thiruvananthapuram", State::Kerala, &["Trivandrum"]),
    place("Vadodara", State::Gujarat, &["Baroda"]),
    place("Varanasi", State::UttarPradesh, &["Banaras", "Benares"]),
    place("Vijayawada", State::AndhraPradesh, &[]),
    place("Visakhapatnam", State::AndhraPradesh, &["Vizag"]),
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
