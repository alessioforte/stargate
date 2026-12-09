use super::*;

fn context_at(timestamp: &str) -> RequestContext {
    RequestContext::new(
        "01JZ000000000000000000000R".to_owned(),
        timestamp.parse().unwrap(),
        None,
        None,
        None,
    )
}

#[test]
fn basic_env_uses_civil_date_time_and_weekday() {
    let env = context_at("2026-01-05T10:30:59Z").env(EnvProfile::Basic);

    assert_eq!(&*env.date, "2026-01-05");
    assert_eq!(&*env.time, "10:30");
    assert_eq!(&*env.day_of_week, "Monday");
}

#[test]
fn basic_env_builds_every_weekday_name() {
    for (date, weekday) in [
        ("2026-01-05T00:00:00Z", "Monday"),
        ("2026-01-06T00:00:00Z", "Tuesday"),
        ("2026-01-07T00:00:00Z", "Wednesday"),
        ("2026-01-08T00:00:00Z", "Thursday"),
        ("2026-01-09T00:00:00Z", "Friday"),
        ("2026-01-10T00:00:00Z", "Saturday"),
        ("2026-01-11T00:00:00Z", "Sunday"),
    ] {
        let env = context_at(date).env(EnvProfile::Basic);
        assert_eq!(&*env.day_of_week, weekday);
    }
}
