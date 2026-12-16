    use std::time::Duration;

    use crate::weather::{self, Outcome, WeatherFeed};

    pub const LOCATE_TIMEOUT: Duration = Duration::from_secs(10);
    pub const MAX_POSITION_AGE: Duration = Duration::from_secs(15 * 60);

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub struct Position {
        lat_centi: i32,
        lon_centi: i32,
    }

    impl Position {
        pub fn from_degrees(latitude: f64, longitude: f64) -> Option<Position> {
            if !latitude.is_finite() || !longitude.is_finite() || latitude.abs() > 90.0 || longitude.abs() > 180.0 {
                return None;
            }
            Some(Position { lat_centi: (latitude * 100.0).round() as i32, lon_centi: (longitude * 100.0).round() as i32 })
        }

        pub fn latitude(&self) -> f64 {
            f64::from(self.lat_centi) / 100.0
        }

        pub fn longitude(&self) -> f64 {
            f64::from(self.lon_centi) / 100.0
        }
    }

    pub fn place_changed(held: Option<Position>, now: Position) -> bool {
        held != Some(now)
    }

    pub fn forecast_url_for(p: Position) -> String {
        weather::forecast_url(p.latitude(), p.longitude())
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Permission {
        Allowed,
        Denied,
        Unknown,
    }

    pub fn permission_from_values(user: Option<&str>, machine: Option<&str>, desktop_apps: Option<&str>) -> Permission {
        let is = |v: Option<&str>, word: &str| v.is_some_and(|s| s.trim().eq_ignore_ascii_case(word));
        if is(user, "Deny") || is(machine, "Deny") || is(desktop_apps, "Deny") {
            Permission::Denied
        } else if is(user, "Allow") {
            Permission::Allowed
        } else {
            Permission::Unknown
        }
    }

    pub fn windows_permission() -> Permission { Permission::Unknown }

    pub fn windows_permission_cached() -> Permission { Permission::Unknown }

    pub const SETTINGS_PAGE: &str = "ms-settings:privacy-location";

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Fix {
        Found(Position),
        Denied,
        Unavailable,
    }

    pub trait PositionSource {
        fn permission(&mut self) -> Permission;
        fn position(&mut self) -> Fix;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Reason {
        NoSource,
        Denied,
        NoPosition,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Route {
        Location(Position),
        City,
        Nothing(Reason),
    }

    pub fn should_ask(switch: bool, permission: Permission) -> bool {
        switch && permission != Permission::Denied
    }

    pub fn choose_route(switch: bool, city_given: bool, permission: Permission, fix: Option<Fix>) -> Route {
        if should_ask(switch, permission)
            && let Some(Fix::Found(p)) = fix
        {
            return Route::Location(p);
        }
        if city_given {
            return Route::City;
        }
        if !switch {
            return Route::Nothing(Reason::NoSource);
        }
        if permission == Permission::Denied || fix == Some(Fix::Denied) {
            Route::Nothing(Reason::Denied)
        } else {
            Route::Nothing(Reason::NoPosition)
        }
    }

    #[derive(Clone, Debug)]
    pub struct LocatedWeather {
        feed: WeatherFeed,
        switch: bool,
        held: Option<Position>,
    }

    impl LocatedWeather {
        pub fn new(city: &str, use_location: bool) -> LocatedWeather {
            LocatedWeather { feed: WeatherFeed::new(city), switch: use_location, held: None }
        }

        pub fn active(&self) -> bool {
            self.switch || self.feed.active()
        }

        pub fn refresh_with(&mut self, source: &mut dyn PositionSource, get: &mut dyn FnMut(&str) -> anyhow::Result<String>) -> Outcome {
            if !self.active() {
                return Outcome::UnknownPlace;
            }
            let permission = if self.switch { source.permission() } else { Permission::Unknown };
            let fix = should_ask(self.switch, permission).then(|| source.position());
            match choose_route(self.switch, self.feed.active(), permission, fix) {
                Route::Location(p) => {
                    if place_changed(self.held, p) {
                        log::debug!("weather: the place of the forecast changed");
                    }
                    self.held = Some(p);
                    let result = get(&forecast_url_for(p)).and_then(|body| weather::parse_current(&body));
                    match result {
                        Ok(o) => Outcome::Weather(o),
                        Err(e) => {
                            log::warn!("weather: {e:#}");
                            Outcome::Failed
                        }
                    }
                }
                Route::City => {
                    self.held = None;
                    let result = self.feed.refresh_with(get);
                    match &result {
                        Ok(None) => log::info!("weather: no place named {:?}", self.feed.city()),
                        Err(e) => log::warn!("weather: {e:#}"),
                        _ => {}
                    }
                    weather::outcome_of(&result)
                }
                Route::Nothing(Reason::NoSource) => Outcome::UnknownPlace,
                Route::Nothing(Reason::Denied) => Outcome::UnknownPlace,
                Route::Nothing(Reason::NoPosition) => Outcome::Failed,
            }
        }

        pub fn poll(&mut self) -> Outcome {
            self.refresh_with(&mut WindowsLocator, &mut |u| weather::http_get(u, weather::TIMEOUT_MS))
        }
    }

    pub struct WindowsLocator;

    impl PositionSource for WindowsLocator {
        fn permission(&mut self) -> Permission {
            windows_permission()
        }

        fn position(&mut self) -> Fix {
            Fix::Unavailable
        }
    }
