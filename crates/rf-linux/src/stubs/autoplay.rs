#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    Nothing,
    OpenDrive,
}

pub fn decide(disabled: Option<u32>, choice: Option<&str>) -> Arrival {
    if disabled == Some(1) {
        return Arrival::Nothing;
    }
    match choice {
        Some(c) if c.eq_ignore_ascii_case("MSTakeNoAction") => Arrival::Nothing,
        _ => Arrival::OpenDrive,
    }
}

pub fn on_removable_arrival() -> Arrival {
    Arrival::Nothing
}
