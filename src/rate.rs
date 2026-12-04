use grafton_ndi::FrameRate;
use std::{fmt, str::FromStr, time::Duration};

/// Rational rate. All scheduling uses absolute frame/sample indices, not a
/// rounded period repeatedly added to the clock.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rate {
    numerator: u32,
    denominator: u32,
}

impl Rate {
    pub fn sdk(self) -> FrameRate {
        FrameRate::new(self.numerator, self.denominator).expect("validated frame rate")
    }

    fn units(self, frame: u64, units_per_second: u64) -> u64 {
        (u128::from(frame) * u128::from(self.denominator) * u128::from(units_per_second)
            / u128::from(self.numerator)) as u64
    }

    pub fn sample(self, frame: u64) -> u64 {
        self.units(frame, 48_000)
    }
    pub fn ticks(self, frame: u64) -> u64 {
        self.units(frame, 10_000_000)
    }
    pub fn millis(self, frame: u64) -> u64 {
        self.units(frame, 1_000)
    }

    pub fn slot(self, elapsed: Duration) -> u64 {
        (elapsed.as_nanos() * u128::from(self.numerator)
            / (1_000_000_000 * u128::from(self.denominator))) as u64
    }

    pub fn deadline(self, frame: u64) -> Duration {
        let nanos = (u128::from(frame) * u128::from(self.denominator) * 1_000_000_000)
            .div_ceil(u128::from(self.numerator));
        Duration::new(
            (nanos / 1_000_000_000) as u64,
            (nanos % 1_000_000_000) as u32,
        )
    }

    pub fn matches(self, rate: FrameRate) -> bool {
        u64::from(self.numerator) * u64::from(rate.denominator())
            == u64::from(rate.numerator()) * u64::from(self.denominator)
    }
}

impl fmt::Display for Rate {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}/{}", self.numerator, self.denominator)
    }
}

impl FromStr for Rate {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let error = || "fps must be 1..=240, e.g. 25, 29.97 or 30000/1001".to_owned();
        let value = match value {
            "23.976" => "24000/1001",
            "29.97" => "30000/1001",
            "59.94" => "60000/1001",
            "119.88" => "120000/1001",
            value => value,
        };
        let (n, d) = value.split_once('/').unwrap_or((value, "1"));
        if n.is_empty() || d.is_empty() || !n.bytes().chain(d.bytes()).all(|b| b.is_ascii_digit()) {
            return Err(error());
        }
        let mut n: u32 = n.parse().map_err(|_| error())?;
        let mut d: u32 = d.parse().map_err(|_| error())?;
        if d == 0 || n < d || u64::from(n) > 240 * u64::from(d) {
            return Err(error());
        }
        let (mut a, mut b) = (n, d);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        n /= a;
        d /= a;
        FrameRate::new(n, d).map_err(|_| error())?;
        Ok(Self {
            numerator: n,
            denominator: d,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_rates_and_broadcast_aliases() {
        for (alias, exact) in [
            ("23.976", "24000/1001"),
            ("29.97", "30000/1001"),
            ("59.94", "60000/1001"),
            ("119.88", "120000/1001"),
            ("25", "25/1"),
        ] {
            assert_eq!(alias.parse::<Rate>().unwrap().to_string(), exact);
        }
        assert_eq!(
            "60000/2002".parse::<Rate>().unwrap(),
            "29.97".parse().unwrap()
        );
        for bad in [
            "0",
            "-25",
            "1/0",
            "0/1",
            "241",
            "0.5",
            "NaN",
            "30/1/1",
            "1/",
            "",
            "4294967296",
            "1/2",
        ] {
            assert!(bad.parse::<Rate>().is_err(), "{bad}");
        }
    }

    #[test]
    fn fractional_audio_has_exact_totals_and_frame_boundaries() {
        for rate in [
            "24",
            "25",
            "30",
            "50",
            "60",
            "24000/1001",
            "30000/1001",
            "60000/1001",
            "120000/1001",
        ] {
            let rate: Rate = rate.parse().unwrap();
            let frames = u64::from(rate.numerator);
            let mut total = 0;
            let min = rate.sample(1);
            for i in 0..frames {
                let count = rate.sample(i + 1) - rate.sample(i);
                assert!((min..=min + 1).contains(&count));
                total += count;
                assert_eq!(rate.slot(rate.deadline(i)), i);
                if i > 0 {
                    assert_eq!(rate.slot(rate.deadline(i) - Duration::from_nanos(1)), i - 1);
                }
            }
            assert_eq!(total, 48_000 * u64::from(rate.denominator));
            assert_eq!(rate.ticks(frames), 10_000_000 * u64::from(rate.denominator));
            let long_run = 1_000_000;
            assert!(
                u128::from(rate.ticks(long_run)) * u128::from(rate.numerator)
                    <= u128::from(long_run) * u128::from(rate.denominator) * 10_000_000
            );
        }
        let rate: Rate = "29.97".parse().unwrap();
        assert_eq!(
            (0..5)
                .map(|i| rate.sample(i + 1) - rate.sample(i))
                .collect::<Vec<_>>(),
            [1601, 1602, 1601, 1602, 1602]
        );
    }
}
