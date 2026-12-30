//! The dock already has an HTTPS client in rf-app. Keep city lookups here
//! so rf-linux needs no new dependency or location service (#4875).
use rf_win::weather::{self, Outcome, WeatherFeed};
use std::time::Duration;

fn client() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_millis(weather::TIMEOUT_MS.into())))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build().into()
}

fn refresh(feed: &mut WeatherFeed, mut fetch: impl FnMut(&str) -> anyhow::Result<ureq::Body>) -> Outcome {
    // Both URLs come from WeatherFeed. Keep the answer bounded even for
    // a compressed response, and keep the query out of error logs.
    let result = feed.refresh_with(&mut |url| {
        let mut body = fetch(url)?;
        let bytes = body.with_config().limit(weather::MAX_BODY as u64).read_to_vec()?;
        Ok(String::from_utf8(bytes)?)
    });
    weather::outcome_of(&result)
}

pub(super) fn poll(feed: &mut WeatherFeed) -> Outcome {
    let agent = client();
    refresh(feed, |url| {
        let response = agent.get(url).call()?;
        anyhow::ensure!(response.status().is_success(), "weather request failed");
        Ok(response.into_body())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn city_weather_is_opt_in_and_reuses_the_geocoded_city() {
        let agent = client();
        assert!(agent.config().https_only());
        assert_eq!(agent.config().max_redirects(), 0);
        assert_eq!(refresh(&mut WeatherFeed::new("   "), |_| panic!("empty city")), Outcome::UnknownPlace);
        let mut feed = WeatherFeed::new("A & B");
        let mut calls = Vec::new();
        for _ in 0..2 {
            let result = refresh(&mut feed, |url| {
                calls.push(url.to_owned());
                let json = if calls.len() == 1 {
                    r#"{"results":[{"name":"A","latitude":40,"longitude":12}]}"#
                } else {
                    r#"{"current":{"temperature_2m":18.0,"weather_code":1,"is_day":1}}"#
                };
                Ok(ureq::Body::builder().data(json.as_bytes().to_vec()))
            });
            let obs = result.observation().expect("reading");
            assert_eq!(obs.text_in(false), "18°");
            assert_eq!(obs.text_in(true), "64°");
        }
        let forecast = weather::forecast_url(40., 12.);
        assert_eq!(calls, [weather::geocode_url("A & B"), forecast.clone(), forecast]);
    }

    #[test]
    fn missing_cities_and_failed_requests_have_different_retry_times() {
        let mut feed = WeatherFeed::new("Missing");
        assert_eq!(refresh(&mut feed, |_| Ok(ureq::Body::builder().data(b"{}".to_vec()))), Outcome::UnknownPlace);
        assert_eq!(refresh(&mut feed, |_| anyhow::bail!("offline")), Outcome::Failed);
        let mut bytes = b"{}".to_vec();
        bytes.resize(weather::MAX_BODY + 1, b' ');
        assert_eq!(refresh(&mut feed, |_| Ok(ureq::Body::builder().data(bytes.clone()))), Outcome::Failed);
    }
}
