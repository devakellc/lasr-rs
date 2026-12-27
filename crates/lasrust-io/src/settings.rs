//! Settings of remote access, with the defaults of the specification
//! (IO-6 to IO-10 and D33; OQ-6: a default that the specification gives as a
//! number is a setting).

use std::time::Duration;

/// Settings of remote access: the HTTP client, and the I/O scheduler that
/// sends every remote request of a run through it. They exist in every
/// build, so that a configuration reads the same with and without the
/// feature `remote`.
///
/// Together the client's settings bound every request in time (IO-8): name
/// resolution and connection have their timeouts; then the headers of the
/// answer must arrive within `headers_timeout`, no read may wait longer than
/// `read_timeout`, and the bytes that arrive from the network for the body
/// must keep up `min_body_rate` over each `body_rate_window`, while what the
/// answer sends beyond its body stays within `answer_overhead` and a quarter
/// of the body.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct HttpSettings {
    /// The longest wait for the name of a host to be resolved (IO-8).
    /// Default 10 s. Through a proxy, the proxy resolves the name of the
    /// host, and the proxy's own name counts against the connection timeout.
    pub resolve_timeout: Duration,
    /// The longest wait for a connection to open: TCP, then the TLS
    /// handshake and the tunnel of a proxy, which `ureq` counts as part of
    /// connecting (IO-8). Default 10 s.
    pub connect_timeout: Duration,
    /// The longest wait of one read or one write while a request is in
    /// progress: an idle timeout (IO-8). Default 30 s. It bounds each read,
    /// not the answer: a server that sends a byte now and then passes it.
    pub read_timeout: Duration,
    /// The longest wait for the whole headers of an answer, from the end of
    /// the request (D33). Default 30 s.
    pub headers_timeout: Duration,
    /// The lowest rate of a body, in bytes per second (D33), counted on the
    /// bytes that arrive from the network: chunk framing, trailers and TLS
    /// records count, whether they give body or not. Default 1,024: a body
    /// that receives fewer than `min_body_rate` times the seconds of
    /// `body_rate_window` bytes in one window fails with a timeout.
    pub min_body_rate: u64,
    /// The window over which the rate of a body is measured (D33). Default
    /// 60 s. The windows follow each other from the end of the headers.
    pub body_rate_window: Duration,
    /// The bytes an answer may send beyond its body, besides a quarter of
    /// the body (IO-15): chunk framing, trailers, TLS records, counted from
    /// the first read from the socket after the headers. Default 1 MiB, past
    /// which the request fails as final. Framing that costs a quarter of
    /// what it frames or less always passes; on large bodies, chunks of
    /// fewer than about 24 bytes and TLS records of fewer than about 88
    /// bytes cost more and are refused, which a larger value allows.
    pub answer_overhead: u64,
    /// The longest remote `.vpc` file that is read, in bytes (IO-15, D109).
    /// Default 512 MiB, some 190,000 files. A catalog made of very small
    /// entries can take 6 times its length in memory. A longer catalog is read
    /// with a larger value, or downloaded: a local file may have 2 GiB.
    pub max_vpc_bytes: u64,
    /// The longest tile of an EPT dataset that is read, local or remote, in
    /// bytes (IO-15, D109). Default 64 MiB. As many tiles can arrive at once
    /// as requests may be in flight, each held whole.
    pub max_tile_bytes: u64,
    /// The I/O scheduler: the limit of requests in flight, retries and
    /// merged ranges (IO-6, IO-9, IO-10). Its ceiling also sizes the pool of
    /// idle connections (IO-7).
    pub scheduler: SchedulerSettings,
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            resolve_timeout: Duration::from_secs(10),
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(30),
            headers_timeout: Duration::from_secs(30),
            min_body_rate: 1024,
            body_rate_window: Duration::from_secs(60),
            answer_overhead: 1 << 20,
            max_vpc_bytes: 512 << 20,
            max_tile_bytes: 64 << 20,
            scheduler: SchedulerSettings::default(),
        }
    }
}

impl HttpSettings {
    /// The rate under which a body is cut (D33), in bytes per second: 0 when
    /// none is, the rate or its window being 0.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn cut_rate(&self) -> u64 {
        if self.body_rate_window.is_zero() {
            0
        } else {
            self.min_body_rate
        }
    }
}

/// Settings of the I/O scheduler, with the numbers of the specification as
/// defaults (OQ-6): the adaptive limit of requests in flight (IO-6), the
/// retries (IO-9) and the merging of ranges (IO-10).
///
/// The limit of IO-6 (D80, D81) starts at `initial_limit` and is `ceiling` at
/// most. It moves at the end of every `interval` in which requests waited for
/// a place under it, and looks at the attempts in flight. The measure is a
/// share, `rate_margin_percent` of [`HttpSettings::min_body_rate`]. The limit
/// is raised to `growth_percent` of itself, rounded up, when a request started
/// since the last raise that let requests start was answered within half of
/// [`HttpSettings::headers_timeout`] and received more than its share; it is
/// taken down to what the requests in flight receive in shares, when that is
/// less. Failures that are more than `failure_percent` of the requests that
/// ended in the last three intervals halve it, at most once in an interval and
/// to no less than 1, and it is not raised for `hold_after_halving`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SchedulerSettings {
    /// The limit of requests in flight when a run starts (IO-6). Default 8.
    /// It is at least 1 and at most `ceiling`.
    pub initial_limit: usize,
    /// The highest limit of requests in flight (IO-6). Default 64; a value
    /// of 0 counts as 1. It is also the number of idle connections kept open
    /// for reuse, per host and in all (IO-7): no more connections than that
    /// are ever busy at once, so none is closed that could be used again.
    pub ceiling: usize,
    /// How often the limit may move, and in which time it is halved at most
    /// once (IO-6). Default 1 s. With zero nothing is measured: the limit is
    /// never raised, and only failures lower it, each by half. The rate of a
    /// body is that of its last 5 s, or of an interval when that is longer.
    pub interval: Duration,
    /// What the limit becomes when it is raised, in percent of itself,
    /// rounded up (IO-6). Default 150: `ceil(1.5 × limit)`. A value of 100 or
    /// less never raises the limit.
    pub growth_percent: u32,
    /// The rate that each request is to keep, its share, in percent of
    /// [`HttpSettings::min_body_rate`], the rate under which a body is cut
    /// (IO-6, D33). Default 200: twice that rate. With zero, or without a
    /// minimum rate, no body is too slow, and the limit falls by failures
    /// alone.
    pub rate_margin_percent: u32,
    /// How many of the requests that ended in the last three intervals may
    /// fail, in percent, before a failure halves the limit (IO-6, D80).
    /// Default 5: one in twenty. Every failure that is retried counts. With
    /// zero every failure halves the limit.
    pub failure_percent: u32,
    /// How long after failures halved the limit, or took a raise back, it is
    /// not raised (IO-6). Default 5 s.
    pub hold_after_halving: Duration,
    /// The most retries of a request whose failure is transient (IO-9).
    /// Default 5: six attempts in all.
    pub retries: u32,
    /// The wait before the first retry, before jitter (IO-9). Retry `k`,
    /// counted from 0, waits this times `2^k` times a factor drawn
    /// uniformly in [0.5, 1.5]. Default 200 ms.
    pub backoff: Duration,
    /// The longest wait before a retry (IO-9). Default 20 s.
    pub max_backoff: Duration,
    /// The largest gap, in bytes, between ranges of one object that are
    /// merged into one request (IO-10). Default 64 KiB.
    pub merge_gap: u64,
    /// The largest request, in bytes, that merged ranges make (IO-10).
    /// Default 8 MiB. A single range larger than this is asked for alone.
    pub merge_max: u64,
    /// The bytes of point data received and not yet decoded past which no
    /// request of point data starts (IO-14), but one that a reader waits for.
    /// What the requests in flight reserve counts: the length of a range or of
    /// a whole object where it is known, else what the objects received from
    /// the host suggest. So does what they receive beyond it, as it arrives:
    /// once that passes this too, those of them needed last are stopped, and
    /// asked for again when there is room. Default 512 MiB. Metadata is never
    /// held back.
    pub max_held_bytes: u64,
    /// The bytes of metadata received that are kept for the run (IO-11, D135):
    /// what was used longest ago is dropped first and is asked for again when
    /// it is needed, and nothing of more than a quarter of this is kept.
    /// Default 256 MiB.
    pub max_metadata_bytes: u64,
    /// The bytes of read units decoded once and still needed, by other chunks,
    /// that are kept (IO-12), by all [`Units`](crate::Units) that live at once: of
    /// each of them those needed again last are dropped first and fetched again.
    /// Default 256 MiB.
    pub max_shared_bytes: u64,
    /// The longest read unit that is asked for whole on the word of a table of
    /// its file, a node of a COPC file or a LAZ chunk, in bytes (EN-42). A
    /// longer one is [`Error::UnitTooLarge`](crate::Error::UnitTooLarge), but a
    /// LAZ chunk of point formats 0 to 5, which is read in pieces. The
    /// engine sets this to the memory budget of the run (EN-22), beyond which
    /// nothing could be decoded; without it, the default is 4 GiB.
    pub max_unit_bytes: u64,
}

impl Default for SchedulerSettings {
    fn default() -> Self {
        Self {
            initial_limit: 8,
            ceiling: 64,
            interval: Duration::from_secs(1),
            growth_percent: 150,
            rate_margin_percent: 200,
            failure_percent: 5,
            hold_after_halving: Duration::from_secs(5),
            retries: 5,
            backoff: Duration::from_millis(200),
            max_backoff: Duration::from_secs(20),
            merge_gap: 64 << 10,
            merge_max: 8 << 20,
            max_held_bytes: 512 << 20,
            max_metadata_bytes: 256 << 20,
            max_shared_bytes: 256 << 20,
            max_unit_bytes: 4 << 30,
        }
    }
}

impl SchedulerSettings {
    /// These settings within `budget`, the memory budget of a run (EN-22): no
    /// unit may be longer than it, and what the I/O layer keeps and holds
    /// takes half of it at most ([`SchedulerSettings::reserved_bytes`]), a
    /// quarter for the bytes not yet decoded and an eighth for each cache.
    #[must_use]
    pub fn with_budget(mut self, budget: u64) -> Self {
        self.max_held_bytes = self.max_held_bytes.min(budget / 4);
        self.max_metadata_bytes = self.max_metadata_bytes.min(budget / 8);
        self.max_shared_bytes = self.max_shared_bytes.min(budget / 8);
        self.max_unit_bytes = budget;
        self
    }

    /// What the engine sets aside for the I/O layer (EN-23): the most bytes of
    /// metadata and of read units that it keeps, and of those not yet decoded.
    pub fn reserved_bytes(&self) -> u64 {
        self.max_held_bytes
            .saturating_add(self.max_metadata_bytes)
            .saturating_add(self.max_shared_bytes)
    }

    /// The ceiling, at least 1.
    #[cfg_attr(not(feature = "remote"), allow(dead_code))]
    pub(crate) fn ceiling(&self) -> usize {
        self.ceiling.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers of the specification, each beside its requirement. A new
    /// setting does not compile here until it has one.
    #[test]
    fn the_defaults_are_those_of_the_specification() {
        let HttpSettings {
            resolve_timeout,
            connect_timeout,
            read_timeout,
            headers_timeout,
            min_body_rate,
            body_rate_window,
            answer_overhead,
            max_vpc_bytes,
            max_tile_bytes,
            scheduler,
        } = HttpSettings::default();
        // IO-8, D33.
        assert_eq!(resolve_timeout.as_millis(), 10_000);
        assert_eq!(connect_timeout.as_millis(), 10_000);
        assert_eq!(read_timeout.as_millis(), 30_000);
        assert_eq!(headers_timeout.as_millis(), 30_000);
        assert_eq!(min_body_rate, 1_024);
        assert_eq!(body_rate_window.as_millis(), 60_000);
        // IO-15, D109: 1 MiB, 512 MiB and 64 MiB.
        assert_eq!(answer_overhead, 1_048_576);
        assert_eq!(max_vpc_bytes, 536_870_912);
        assert_eq!(max_tile_bytes, 67_108_864);

        let SchedulerSettings {
            initial_limit,
            ceiling,
            interval,
            growth_percent,
            rate_margin_percent,
            failure_percent,
            hold_after_halving,
            retries,
            backoff,
            max_backoff,
            merge_gap,
            merge_max,
            max_held_bytes,
            max_metadata_bytes,
            max_shared_bytes,
            max_unit_bytes,
        } = scheduler;
        // IO-6, D80, D81.
        assert_eq!((initial_limit, ceiling), (8, 64));
        assert_eq!(interval.as_millis(), 1_000);
        assert_eq!((growth_percent, rate_margin_percent), (150, 200));
        assert_eq!(failure_percent, 5);
        assert_eq!(hold_after_halving.as_millis(), 5_000);
        // IO-9.
        assert_eq!(retries, 5);
        assert_eq!(backoff.as_millis(), 200);
        assert_eq!(max_backoff.as_millis(), 20_000);
        // IO-10: 64 KiB and 8 MiB.
        assert_eq!((merge_gap, merge_max), (65_536, 8_388_608));
        // IO-14: 512 MiB.
        assert_eq!(max_held_bytes, 536_870_912);
        // IO-11 (D135) and IO-12: 256 MiB each.
        assert_eq!(max_metadata_bytes, 268_435_456);
        assert_eq!(max_shared_bytes, 268_435_456);
        // EN-42: 4 GiB, without a memory budget.
        assert_eq!(max_unit_bytes, 4_294_967_296);
    }

    /// What the I/O layer keeps and holds takes half of a small budget at most,
    /// and no more than its defaults of a large one.
    #[test]
    fn a_budget_bounds_what_is_kept_and_held() {
        let of = |budget| SchedulerSettings::default().with_budget(budget);
        let small = of(1 << 30);
        assert_eq!(small.reserved_bytes(), 1 << 29);
        assert_eq!(small.max_unit_bytes, 1 << 30);
        let large = of(64 << 30);
        assert_eq!(large.reserved_bytes(), 1 << 30);
        assert_eq!(large.max_unit_bytes, 64 << 30);
    }

    /// No body is cut without a minimum rate or without a window to measure
    /// it over (D33), so none is too slow for the limit (IO-6).
    #[test]
    fn without_a_rate_or_a_window_no_body_is_cut() {
        let defaults = HttpSettings::default();
        assert_eq!(defaults.cut_rate(), 1024);
        let no_window = HttpSettings {
            body_rate_window: Duration::ZERO,
            ..defaults.clone()
        };
        assert_eq!(no_window.cut_rate(), 0);
        let no_rate = HttpSettings {
            min_body_rate: 0,
            ..defaults
        };
        assert_eq!(no_rate.cut_rate(), 0);
    }
}
