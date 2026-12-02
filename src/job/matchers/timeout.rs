use std::time::Duration;

pub(crate) const TIMEOUT_VARIABLE: &str = "GITHUB_ACTIONS_RUNNER_ISSUE_MATCHER_TIMEOUT";

pub(crate) fn matcher_timeout(variable: Option<&str>, environment: Option<&str>) -> Duration {
    variable
        .and_then(parse)
        .or_else(|| environment.and_then(parse))
        .unwrap_or(Duration::from_secs(1))
}

// TimeSpan's invariant forms use days, [days.]hours:minutes:seconds, or
// hours:minutes. Fractions are measured in 100 ns ticks.
fn parse(value: &str) -> Option<Duration> {
    let parts: Vec<_> = value.trim().split(':').collect();
    let (days, hours, minutes, seconds) = match parts.as_slice() {
        [days] => (number(days)?, 0, 0, "0"),
        [first, minutes] => {
            let (days, hours) = day_hours(first)?;
            (days, hours, number(minutes)?, "0")
        }
        [first, middle, last] => {
            let (days, hours) = day_hours(first)?;
            let middle = number(middle)?;
            if !first.contains('.') && (hours > 23 || middle > 59 || second_parts(last).is_none()) {
                (hours, middle, number(last)?, "0")
            } else {
                (days, hours, middle, *last)
            }
        }
        [days, hours, minutes, seconds] => {
            (number(days)?, number(hours)?, number(minutes)?, *seconds)
        }
        _ => return None,
    };
    let (seconds, nanos) = second_parts(seconds)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    let seconds = days
        .checked_mul(86400)?
        .checked_add(hours * 3600 + minutes * 60 + seconds)?;
    let duration = Duration::new(seconds, nanos);
    (!duration.is_zero() && duration <= Duration::new(922_337_203_685, 477_580_700))
        .then_some(duration)
}

fn number(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn day_hours(value: &str) -> Option<(u64, u64)> {
    if let Some((days, hours)) = value.split_once('.') {
        Some((number(days)?, number(hours)?))
    } else {
        Some((0, number(value)?))
    }
}

fn second_parts(value: &str) -> Option<(u64, u32)> {
    let (seconds, nanos) = if let Some((seconds, fraction)) = value.split_once('.') {
        if fraction.is_empty() || fraction.len() > 7 {
            return None;
        }
        let nanos = number(fraction)? as u32 * 10_u32.pow(9 - fraction.len() as u32);
        (
            if seconds.is_empty() {
                0
            } else {
                number(seconds)?
            },
            nanos,
        )
    } else {
        (number(value)?, 0)
    };
    (seconds <= 59).then_some((seconds, nanos))
}

#[cfg(test)]
#[path = "timeout_test.rs"]
mod timeout_test;
