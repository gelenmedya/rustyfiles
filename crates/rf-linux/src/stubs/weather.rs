    use std::time::Duration;

    use serde::Deserialize;

    pub const REFRESH_EVERY: Duration = Duration::from_secs(30 * 60);
    pub const TIMEOUT_MS: u32 = 8_000;
    const MAX_BODY: usize = 256 * 1024;

    const GEOCODING: &str = "https://geocoding-api.open-meteo.com/v1/search";
    const FORECAST: &str = "https://api.open-meteo.com/v1/forecast";

    #[derive(Clone, Debug, PartialEq)]
    pub struct Place {
        pub name: String,
        pub latitude: f64,
        pub longitude: f64,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Observation {
        pub temp_c: f32,
        pub code: u8,
        pub is_day: bool,
    }

    impl Observation {
        pub fn text(&self) -> String {
            temperature_text(self.temp_c)
        }

        pub fn glyph(&self) -> char {
            glyph(self.code, self.is_day)
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Condition {
        Clear,
        MainlyClear,
        PartlyCloudy,
        Overcast,
        Fog,
        Drizzle,
        Rain,
        FreezingRain,
        RainShowers,
        Snow,
        SnowGrains,
        SnowShowers,
        Thunderstorm,
        ThunderstormHail,
        Unknown,
    }

    pub fn condition(code: u8) -> Condition {
        match code {
            0 => Condition::Clear,
            1 => Condition::MainlyClear,
            2 => Condition::PartlyCloudy,
            3 => Condition::Overcast,
            45 | 48 => Condition::Fog,
            51 | 53 | 55 => Condition::Drizzle,
            56 | 57 | 66 | 67 => Condition::FreezingRain,
            61 | 63 | 65 => Condition::Rain,
            71 | 73 | 75 => Condition::Snow,
            77 => Condition::SnowGrains,
            80..=82 => Condition::RainShowers,
            85 | 86 => Condition::SnowShowers,
            95 => Condition::Thunderstorm,
            96 | 99 => Condition::ThunderstormHail,
            _ => Condition::Unknown,
        }
    }

    pub fn glyph(code: u8, is_day: bool) -> char {
        match condition(code) {
            Condition::Clear | Condition::MainlyClear => {
                if is_day {
                    '\u{E706}'
                } else {
                    '\u{EC46}'
                }
            }
            Condition::PartlyCloudy | Condition::Overcast | Condition::Unknown => '\u{E753}',
            Condition::Fog => '\u{EA37}',
            Condition::Drizzle | Condition::Rain | Condition::FreezingRain | Condition::RainShowers => '\u{EB42}',
            Condition::Snow | Condition::SnowGrains | Condition::SnowShowers => '\u{EA38}',
            Condition::Thunderstorm | Condition::ThunderstormHail => '\u{E945}',
        }
    }

    pub fn temperature_text(t: f32) -> String {
        if !t.is_finite() {
            return String::new();
        }
        format!("{}°", t.round() as i32)
    }

    pub fn percent_encode(s: &str) -> String {
        let mut out = String::with_capacity(s.len() * 3);
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    pub fn geocode_url(city: &str) -> String {
        format!("{GEOCODING}?name={}&count=1&language=en&format=json", percent_encode(city.trim()))
    }

    pub fn forecast_url(latitude: f64, longitude: f64) -> String {
        format!("{FORECAST}?latitude={latitude:.4}&longitude={longitude:.4}&current=temperature_2m,weather_code,is_day&timezone=auto")
    }

    #[derive(Deserialize)]
    struct GeoResponse {
        results: Option<Vec<GeoHit>>,
    }

    #[derive(Deserialize)]
    struct GeoHit {
        name: Option<String>,
        latitude: f64,
        longitude: f64,
    }

    #[derive(Deserialize)]
    struct ForecastResponse {
        current: Option<Current>,
    }

    #[derive(Deserialize)]
    struct Current {
        temperature_2m: Option<f64>,
        weather_code: Option<i64>,
        is_day: Option<i64>,
    }

    pub fn parse_geocode(json: &str) -> anyhow::Result<Option<Place>> {
        let r: GeoResponse = serde_json::from_str(json)?;
        Ok(r.results.and_then(|v| v.into_iter().next()).filter(|h| h.latitude.is_finite() && h.longitude.is_finite() && h.latitude.abs() <= 90.0 && h.longitude.abs() <= 180.0).map(
            |h| Place { name: h.name.unwrap_or_default(), latitude: h.latitude, longitude: h.longitude },
        ))
    }

    pub fn parse_current(json: &str) -> anyhow::Result<Observation> {
        let r: ForecastResponse = serde_json::from_str(json)?;
        let c = r.current.ok_or_else(|| anyhow::anyhow!("the answer has no current weather"))?;
        let t = c.temperature_2m.ok_or_else(|| anyhow::anyhow!("the answer has no temperature"))?;
        let code = c.weather_code.ok_or_else(|| anyhow::anyhow!("the answer has no weather code"))?;
        anyhow::ensure!(t.is_finite() && (-100.0..=70.0).contains(&t), "a temperature of {t} degrees is not believable");
        Ok(Observation { temp_c: t as f32, code: u8::try_from(code).unwrap_or(u8::MAX), is_day: c.is_day.unwrap_or(1) != 0 })
    }

    pub fn http_get(_url: &str, _timeout_ms: u32) -> anyhow::Result<String> {
        http_get_limited(_url, _timeout_ms, MAX_BODY)
    }

    pub fn http_get_limited(_url: &str, _timeout_ms: u32, _max_body: usize) -> anyhow::Result<String> {
        anyhow::bail!("network requests are not available on Linux yet")
    }

    #[derive(Clone, Debug, Default)]
    pub struct WeatherFeed {
        city: String,
        place: Option<Place>,
    }

    impl WeatherFeed {
        pub fn new(city: &str) -> WeatherFeed {
            WeatherFeed { city: city.trim().to_string(), place: None }
        }

        pub fn city(&self) -> &str {
            &self.city
        }

        pub fn set_city(&mut self, city: &str) {
            let city = city.trim();
            if city != self.city {
                self.city = city.to_string();
                self.place = None;
            }
        }

        pub fn active(&self) -> bool {
            !self.city.is_empty()
        }

        pub fn refresh_with(&mut self, get: &mut dyn FnMut(&str) -> anyhow::Result<String>) -> anyhow::Result<Option<Observation>> {
            if !self.active() {
                return Ok(None);
            }
            if self.place.is_none() {
                match parse_geocode(&get(&geocode_url(&self.city))?)? {
                    Some(p) => self.place = Some(p),
                    None => return Ok(None),
                }
            }
            let Some(p) = &self.place else { return Ok(None) };
            let obs = parse_current(&get(&forecast_url(p.latitude, p.longitude))?)?;
            Ok(Some(obs))
        }

        pub fn refresh(&mut self) -> anyhow::Result<Option<Observation>> {
            self.refresh_with(&mut |u| http_get(u, TIMEOUT_MS))
        }

        pub fn poll(&mut self) -> Outcome {
            let result = self.refresh();
            let outcome = outcome_of(&result);
            match &result {
                Ok(None) if self.active() => log::info!("weather: no place named {:?}", self.city),
                Err(e) => log::warn!("weather: {e:#}"),
                _ => {}
            }
            outcome
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Outcome {
        Weather(Observation),
        UnknownPlace,
        Failed,
    }

    impl Outcome {
        pub fn observation(&self) -> Option<Observation> {
            match self {
                Outcome::Weather(o) => Some(*o),
                _ => None,
            }
        }
    }

    pub fn outcome_of(result: &anyhow::Result<Option<Observation>>) -> Outcome {
        match result {
            Ok(Some(o)) => Outcome::Weather(*o),
            Ok(None) => Outcome::UnknownPlace,
            Err(_) => Outcome::Failed,
        }
    }
