use std::time::Duration;

use tartarust_ipc::KeyDelays;

/// Counts delays by their magnitude: bucket `n` holds those below 2^n microseconds. That
/// is exact enough to tell a healthy key path from one that waits for something.
#[derive(Default)]
pub struct KeyDelayHistogram {
    buckets: [u64; 32],
    slowest: Duration,
}

impl KeyDelayHistogram {
    pub fn record(&mut self, delay: Duration) {
        let microseconds = delay.as_micros() as u64;
        let bucket = (u64::BITS - microseconds.leading_zeros()) as usize;
        self.buckets[bucket.min(self.buckets.len() - 1)] += 1;
        self.slowest = self.slowest.max(delay);
    }

    pub fn summary(&self) -> KeyDelays {
        let measured_keys: u64 = self.buckets.iter().sum();
        let slowest_microseconds = self.slowest.as_micros() as u64;
        let below = |percent: u64| {
            let wanted = (measured_keys * percent).div_ceil(100);
            let mut counted = 0;
            let bucket = self.buckets.iter().position(|count| {
                counted += count;
                counted >= wanted
            });
            bucket.map_or(slowest_microseconds, |bucket| {
                (1 << bucket).min(slowest_microseconds)
            })
        };

        KeyDelays {
            measured_keys,
            median_microseconds: below(50),
            percentile_99_microseconds: below(99),
            slowest_microseconds,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_slow_keys_show_up_only_where_they_belong() {
        let mut histogram = KeyDelayHistogram::default();
        for _ in 0..197 {
            histogram.record(Duration::from_micros(20));
        }
        for _ in 0..3 {
            histogram.record(Duration::from_micros(32_100));
        }

        assert_eq!(
            histogram.summary(),
            KeyDelays {
                measured_keys: 200,
                median_microseconds: 32,
                percentile_99_microseconds: 32_100,
                slowest_microseconds: 32_100,
            }
        );
    }

    #[test]
    fn extremes_do_not_leave_the_buckets() {
        let mut histogram = KeyDelayHistogram::default();
        assert_eq!(histogram.summary().median_microseconds, 0);
        histogram.record(Duration::ZERO);
        histogram.record(Duration::from_secs(1 << 40));
        assert_eq!(histogram.summary().measured_keys, 2);
    }
}
