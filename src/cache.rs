//! Time-bounded cache of search results, per window.
//!
//! UIA tree walks are by far the most expensive thing jumpkey does on a
//! single hotkey press — for content-rich pages (Gmail, GitHub, large
//! dashboards) we routinely descend 25+ levels and visit a few thousand
//! nodes. When the user fires the hotkey, dismisses with `Esc`, and
//! immediately tries again — a common "I missed the right hint" flow —
//! recomputing the entire tree is pure waste.
//!
//! [`CacheManager`] keeps one value per window, keyed by an opaque
//! [`WindowKey`] (the platform backend turns its native handle into a
//! `u64` so this module stays cross-platform). The value is whatever the
//! backend needs to build a [`crate::app::Snapshot`] again: on Windows,
//! the elements *and* the UIA handles they refer to. Because an entry
//! owns its handles, a cached element can never name another window's
//! control (issue #22); before step 6 entries held only element ids
//! into a table the backend replaced on every walk.
//!
//! Entries expire either by **age** (`cache_ttl_ms`) or by an **explicit
//! invalidation signal** the backend posts when it knows the underlying
//! window changed (resized, scrolled, lost focus, …). Every entry records
//! its [`Origin`]: the hotkey path only uses its own entries, as it
//! always has (serving the pre-warm worker's entries is roadmap step 8).
//!
//! **The newest walk wins.** The hotkey path and the pre-warm worker
//! can walk the same window at the same time, and the slower one
//! finishes last. Each insert says when its walk *started*, and an entry
//! is only replaced by a walk that started no earlier than the one it
//! holds. Otherwise a pre-warm walk that began before a press's walk
//! could overwrite the press's fresher entry, and the next press, which
//! refuses pre-warm entries, would walk again.
//!
//! The cache is intentionally simple — just a `HashMap` plus a `Clock`
//! abstraction so unit tests don't need to call `Instant::now`. We
//! never spawn a sweeper thread; expired entries are evicted when their
//! key is asked for, on every insert (so they stop holding handles), or
//! by [`CacheManager::sweep`].
//!
//! Evicted values are not dropped inside the cache: they wait in
//! [`CacheManager::take_evicted`] so callers can drop them **after**
//! releasing the lock ([`with_cache`], [`get_or_walk`]). Dropping a
//! value releases backend handles (COM objects on Windows), and the
//! window-moved hook takes the same lock on the main thread; releasing
//! handles while holding it could re-enter the hook and deadlock.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// Opaque per-window cache key. The Windows backend stuffs `HWND` into
/// a `u64`; future platforms (X11 `Window`, Wayland surface ID, AT-SPI
/// path hash, …) can do likewise. Using a dumb integer here keeps this
/// module free of `cfg`-gated platform types.
pub type WindowKey = u64;

/// Who made a cache entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A search for a pick (the hotkey path).
    Hotkey,
    /// The cache-warming worker, ahead of a pick.
    Prewarm,
}

/// A value the cache can hold.
pub trait Cacheable: Clone {
    /// True when the search found nothing. Empty results are never
    /// cached: they're usually a page Chromium hadn't built yet (#53),
    /// and caching one would serve "nothing" again on the next press.
    fn is_empty(&self) -> bool;
}

impl<T> Cacheable for Arc<[T]> {
    fn is_empty(&self) -> bool {
        self.as_ref().is_empty()
    }
}

/// Result of [`CacheManager::lookup`].
#[derive(Debug)]
pub enum Lookup<V> {
    /// A fresh entry with the asked-for origin.
    Hit(V),
    /// A fresh entry exists, but another origin made it. The caller
    /// searches again; the entry is left in place.
    OtherOrigin,
    /// No usable entry: none cached, expired, or caching disabled.
    Miss,
}

/// Pluggable monotonic clock so unit tests don't have to sleep.
///
/// The default impl is [`SystemClock`] which delegates to
/// [`Instant::now`]. Tests inject a mock clock instead.
pub trait Clock: Send + Sync + 'static {
    /// Return the current "now" tick. Only the *delta* between two
    /// calls matters; absolute values are not exposed.
    fn now(&self) -> Instant;
}

/// Production clock. One per `CacheManager`; ZST so creating a
/// manager doesn't allocate.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Single cache entry: the value plus when and by whom it was made.
#[derive(Debug, Clone)]
pub struct CacheEntry<V> {
    /// The cached search result. Cloning it should be cheap (`Arc`s).
    pub value: V,
    /// When this entry was inserted, used to compute age against the
    /// configured TTL.
    pub captured_at: Instant,
    /// When the walk that made it started; decides which of two walks
    /// of the same window is kept (see the module docs).
    pub walk_started: Instant,
    /// Who made the entry.
    pub origin: Origin,
}

/// In-memory cache of [`CacheEntry`]s keyed by [`WindowKey`].
///
/// Not thread-safe by itself: the hotkey path and the pre-warm worker
/// share one behind a `parking_lot::Mutex` (see [`get_or_walk`]).
pub struct CacheManager<V, C: Clock = SystemClock> {
    entries: HashMap<WindowKey, CacheEntry<V>>,
    ttl: Duration,
    /// `false` disables the cache entirely — every lookup misses and
    /// `insert` is a no-op. Lets users toggle caching from Settings
    /// without restarting.
    enabled: bool,
    clock: C,
    /// Values removed from `entries`, waiting to be dropped outside the
    /// lock (see the module docs).
    evicted: Vec<V>,
}

impl<V: Cacheable> CacheManager<V, SystemClock> {
    /// Build a cache that uses the real [`Instant::now`] clock.
    pub fn new(ttl_ms: u64, enabled: bool) -> Self {
        Self::with_clock(ttl_ms, enabled, SystemClock)
    }
}

impl<V: Cacheable, C: Clock> CacheManager<V, C> {
    /// Construct a cache with an explicit clock implementation. Tests
    /// pass a mock clock; production calls [`Self::new`].
    pub fn with_clock(ttl_ms: u64, enabled: bool, clock: C) -> Self {
        Self {
            entries: HashMap::new(),
            ttl: Duration::from_millis(ttl_ms),
            enabled,
            clock,
            evicted: Vec::new(),
        }
    }

    /// Remove `key`'s entry, keeping its value for [`Self::take_evicted`].
    fn evict(&mut self, key: WindowKey) -> bool {
        match self.entries.remove(&key) {
            Some(entry) => {
                self.evicted.push(entry.value);
                true
            }
            None => false,
        }
    }

    /// Values removed since the last call, for the caller to drop once
    /// it has released the lock. [`with_cache`] and [`get_or_walk`] do
    /// this for you.
    pub fn take_evicted(&mut self) -> Vec<V> {
        std::mem::take(&mut self.evicted)
    }

    /// Update runtime knobs without losing existing entries (the
    /// Settings dialog can flip caching on/off mid-session).
    pub fn reconfigure(&mut self, ttl_ms: u64, enabled: bool) {
        self.ttl = Duration::from_millis(ttl_ms);
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }

    /// The cache's clock. Read it before a walk and pass the result to
    /// [`Self::insert`] as the walk's start.
    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    fn is_fresh(&self, entry: &CacheEntry<V>, now: Instant) -> bool {
        now.duration_since(entry.captured_at) <= self.ttl
    }

    /// Look up `key` for a caller that only accepts entries made by
    /// `origin`. Returns [`Lookup::Hit`] only for an entry younger than
    /// `ttl_ms` *and* from that origin. Expired entries are removed in
    /// passing. A hit is a clone of the value (refcount bumps).
    pub fn lookup(&mut self, key: WindowKey, origin: Origin) -> Lookup<V> {
        if !self.enabled {
            return Lookup::Miss;
        }
        let now = self.clock.now();
        match self.entries.get(&key) {
            Some(entry) if self.is_fresh(entry, now) => {
                let age_ms = now.duration_since(entry.captured_at).as_millis() as u64;
                if entry.origin == origin {
                    tracing::debug!(key, age_ms, "cache hit");
                    Lookup::Hit(entry.value.clone())
                } else {
                    tracing::debug!(key, age_ms, other = ?entry.origin, "cache entry from another origin");
                    Lookup::OtherOrigin
                }
            }
            Some(_) => {
                tracing::debug!(key, "cache entry expired");
                self.evict(key);
                Lookup::Miss
            }
            None => Lookup::Miss,
        }
    }

    /// True when `key` has an entry younger than `ttl_ms`, from any
    /// origin. The cache-warming worker uses this to skip windows that
    /// are already cached, so it doesn't replace the hotkey path's own
    /// (usable) entry with one the hotkey path won't use. Expired
    /// entries are removed in passing.
    pub fn has_fresh(&mut self, key: WindowKey) -> bool {
        if !self.enabled {
            return false;
        }
        let now = self.clock.now();
        match self.entries.get(&key) {
            Some(entry) if self.is_fresh(entry, now) => true,
            Some(_) => {
                self.evict(key);
                false
            }
            None => false,
        }
    }

    /// Store a search result made by `origin` from a walk that started
    /// at `walk_started` (read from [`Self::now`]), replacing the entry
    /// for the same key unless that entry came from a walk that started
    /// later (the newest walk wins). Returns whether it was stored.
    ///
    /// Does nothing when caching is disabled or the value is empty (see
    /// [`Cacheable::is_empty`]), so callers can always insert after a
    /// search. Expired entries are swept first, so the map never keeps
    /// handles alive past their TTL for long. A value that isn't stored
    /// is dropped outside the lock like an evicted one.
    pub fn insert(
        &mut self,
        key: WindowKey,
        value: V,
        origin: Origin,
        walk_started: Instant,
    ) -> bool {
        if !self.enabled || value.is_empty() {
            self.evicted.push(value);
            return false;
        }
        self.sweep();
        if let Some(held) = self.entries.get(&key) {
            if held.walk_started > walk_started {
                tracing::debug!(
                    key,
                    ?origin,
                    held = ?held.origin,
                    "cache keeps the entry from a newer walk"
                );
                self.evicted.push(value);
                return false;
            }
        }
        let captured_at = self.clock.now();
        let replaced = self.entries.insert(
            key,
            CacheEntry {
                value,
                captured_at,
                walk_started,
                origin,
            },
        );
        self.evicted.extend(replaced.map(|e| e.value));
        true
    }

    /// Drop the entry for `key`. Used when the backend has positive
    /// evidence the cache is stale (window moved/resized, scroll
    /// happened, focus left and came back). Idempotent — invalidating
    /// a key that isn't cached is fine.
    pub fn invalidate(&mut self, key: WindowKey) {
        if self.evict(key) {
            tracing::debug!(key, "cache invalidated");
        }
    }

    /// Drop every entry `origin` made. A pick's re-search uses it so no
    /// window in its scope is served from the cache (roadmap step 6,
    /// PR 5).
    pub fn invalidate_origin(&mut self, origin: Origin) {
        let keys: Vec<WindowKey> = self
            .entries
            .iter()
            .filter(|(_, e)| e.origin == origin)
            .map(|(k, _)| *k)
            .collect();
        for key in keys {
            self.evict(key);
        }
    }

    /// Remove every entry.
    pub fn clear(&mut self) {
        self.evicted
            .extend(self.entries.drain().map(|(_, entry)| entry.value));
    }

    /// Remove all entries older than `ttl_ms`.
    pub fn sweep(&mut self) {
        let now = self.clock.now();
        let ttl = self.ttl;
        let expired: Vec<WindowKey> = self
            .entries
            .iter()
            .filter(|(_, entry)| now.duration_since(entry.captured_at) > ttl)
            .map(|(key, _)| *key)
            .collect();
        for key in expired {
            self.evict(key);
        }
    }

    /// Number of entries currently held (incl. expired ones not yet
    /// evicted). Exposed for diagnostics / tests.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True iff the cache holds zero entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True when caching is currently turned on.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

/// How [`get_or_walk`] got its value. [`Self::as_str`] is telemetry's
/// `cache` value on the `enumerate` span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheUse {
    /// Served from a fresh entry of the caller's origin.
    Hit,
    /// Searched: no usable entry.
    Miss,
    /// Searched: a fresh entry existed, but another origin made it.
    Rejected,
}

impl CacheUse {
    /// Telemetry's spelling: `hit`, `miss`, `hit_rejected`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Rejected => "hit_rejected",
        }
    }
}

/// Run `f` on the locked cache, then drop whatever it evicted after the
/// lock is released (see the module docs). Use this for every access
/// outside [`get_or_walk`].
pub fn with_cache<V, C, R>(
    cache: &Mutex<CacheManager<V, C>>,
    f: impl FnOnce(&mut CacheManager<V, C>) -> R,
) -> R
where
    V: Cacheable,
    C: Clock,
{
    let (result, evicted) = {
        let mut guard = cache.lock();
        let result = f(&mut guard);
        (result, guard.take_evicted())
    };
    drop(evicted);
    result
}

/// The cached value for `key` if `origin` made a fresh one, else the
/// result of `walk`, stored under `origin` (unless empty). The lock is
/// not held while `walk` runs, so the other user of the cache (the
/// pre-warm worker, or the hotkey path) is never blocked behind a walk.
pub fn get_or_walk<V, C, E>(
    cache: &Mutex<CacheManager<V, C>>,
    key: WindowKey,
    origin: Origin,
    walk: impl FnOnce() -> Result<V, E>,
) -> Result<(V, CacheUse), E>
where
    V: Cacheable,
    C: Clock,
{
    let (lookup, started) = with_cache(cache, |c| (c.lookup(key, origin), c.now()));
    let used = match lookup {
        Lookup::Hit(value) => return Ok((value, CacheUse::Hit)),
        Lookup::OtherOrigin => CacheUse::Rejected,
        Lookup::Miss => CacheUse::Miss,
    };
    let value = walk()?;
    with_cache(cache, |c| c.insert(key, value.clone(), origin, started));
    Ok((value, used))
}

#[cfg(test)]
pub(crate) mod test_clock {
    //! Mockable clock for deterministic cache TTL tests. Public to the
    //! crate (not the world) so other modules' tests can drive time
    //! without sleeping.

    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::Clock;

    /// A clock that only moves when told to. Clones share the same time,
    /// so a test can keep one and hand the other to a cache.
    #[derive(Clone)]
    pub struct MockClock {
        anchor: Instant,
        offset_ns: Arc<AtomicU64>,
    }

    impl MockClock {
        pub fn new() -> Self {
            Self {
                anchor: Instant::now(),
                offset_ns: Arc::new(AtomicU64::new(0)),
            }
        }

        pub fn advance(&self, by: Duration) {
            self.offset_ns
                .fetch_add(by.as_nanos() as u64, Ordering::Relaxed);
        }
    }

    impl Clock for MockClock {
        fn now(&self) -> Instant {
            self.anchor + Duration::from_nanos(self.offset_ns.load(Ordering::Relaxed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_clock::MockClock;
    use super::*;

    type Value = Arc<[u32]>;

    fn v(items: &[u32]) -> Value {
        Arc::from(items)
    }

    fn cache(ttl_ms: u64) -> CacheManager<Value, MockClock> {
        CacheManager::with_clock(ttl_ms, true, MockClock::new())
    }

    /// Hotkey-origin helpers so the TTL tests read simply.
    trait HotkeyOnly {
        fn put(&mut self, key: WindowKey, value: Value);
        fn get(&mut self, key: WindowKey) -> Option<Value>;
    }

    impl HotkeyOnly for CacheManager<Value, MockClock> {
        fn put(&mut self, key: WindowKey, value: Value) {
            self.insert(key, value, Origin::Hotkey, self.now());
        }
        fn get(&mut self, key: WindowKey) -> Option<Value> {
            match self.lookup(key, Origin::Hotkey) {
                Lookup::Hit(e) => Some(e),
                Lookup::OtherOrigin => panic!("unexpected other origin"),
                Lookup::Miss => None,
            }
        }
    }

    #[test]
    fn empty_cache_returns_none() {
        let mut c = cache(500);
        assert!(c.get(42).is_none());
    }

    #[test]
    fn insert_then_get_round_trips() {
        let mut c = cache(500);
        c.put(1, v(&[1, 2]));
        assert_eq!(c.get(1).expect("fresh entry should hit").len(), 2);
    }

    #[test]
    fn entry_expires_after_ttl() {
        let mut c = cache(100);
        c.put(1, v(&[1]));
        c.clock.advance(Duration::from_millis(101));
        assert!(c.get(1).is_none(), "entry past TTL must miss");
    }

    #[test]
    fn entry_within_ttl_hits() {
        let mut c = cache(500);
        c.put(1, v(&[1]));
        c.clock.advance(Duration::from_millis(499));
        assert!(c.get(1).is_some(), "entry inside TTL must hit");
    }

    #[test]
    fn empty_values_are_never_cached() {
        let mut c = cache(500);
        c.put(1, v(&[]));
        assert!(c.is_empty());
        assert!(c.get(1).is_none());
    }

    #[test]
    fn invalidate_drops_entry() {
        let mut c = cache(500);
        c.put(1, v(&[1]));
        c.invalidate(1);
        assert!(c.get(1).is_none());
    }

    #[test]
    fn invalidate_origin_keeps_the_other_origins_entries() {
        let mut c = cache(500);
        let now = c.now();
        c.insert(1, v(&[1]), Origin::Hotkey, now);
        c.insert(2, v(&[2]), Origin::Prewarm, now);
        c.insert(3, v(&[3]), Origin::Hotkey, now);
        c.invalidate_origin(Origin::Hotkey);
        assert_eq!(c.len(), 1);
        assert!(matches!(c.lookup(2, Origin::Prewarm), Lookup::Hit(_)));
        assert_eq!(c.take_evicted().len(), 2, "dropped outside the lock");
    }

    #[test]
    fn invalidate_unknown_key_is_noop() {
        let mut c = cache(500);
        c.invalidate(999);
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn clear_empties_cache() {
        let mut c = cache(500);
        c.put(1, v(&[1]));
        c.put(2, v(&[2]));
        c.clear();
        assert!(c.is_empty());
    }

    #[test]
    fn disabled_cache_misses_everything() {
        let mut c: CacheManager<Value, MockClock> =
            CacheManager::with_clock(500, false, MockClock::new());
        c.put(1, v(&[1]));
        assert!(c.get(1).is_none());
        assert_eq!(c.len(), 0, "insert should be a no-op when disabled");
        assert!(!c.has_fresh(1));
    }

    #[test]
    fn reconfigure_disabling_clears_entries() {
        let mut c = cache(500);
        c.put(1, v(&[1]));
        c.reconfigure(500, false);
        assert!(c.is_empty());
        assert!(!c.is_enabled());
    }

    #[test]
    fn sweep_evicts_stale_keeps_fresh() {
        let mut c = cache(100);
        c.put(1, v(&[1]));
        c.clock.advance(Duration::from_millis(150));
        c.entries.insert(
            2,
            CacheEntry {
                value: v(&[2]),
                captured_at: c.clock.now(),
                walk_started: c.clock.now(),
                origin: Origin::Hotkey,
            },
        );
        c.sweep();
        assert!(c.get(1).is_none(), "stale entry should be swept");
        assert!(c.get(2).is_some(), "fresh entry should survive sweep");
    }

    #[test]
    fn insert_sweeps_expired_entries() {
        // Expired entries hold backend handles; an insert drops them.
        let mut c = cache(100);
        c.put(1, v(&[1]));
        c.put(2, v(&[2]));
        c.clock.advance(Duration::from_millis(150));
        c.put(3, v(&[3]));
        assert_eq!(c.len(), 1);
        assert!(c.get(3).is_some());
    }

    #[test]
    fn get_evicts_stale_lazily() {
        let mut c = cache(100);
        c.put(1, v(&[1]));
        c.clock.advance(Duration::from_millis(150));
        let _ = c.get(1);
        assert_eq!(c.len(), 0, "stale entry should be evicted by get()");
    }

    #[test]
    fn cache_hit_is_refcount_bump_not_clone() {
        let mut c = cache(500);
        let original = v(&[1, 2]);
        c.put(1, Arc::clone(&original));
        let got = c.get(1).expect("fresh entry should hit");
        assert!(
            Arc::ptr_eq(&got, &original),
            "cache hit must hand back the same allocation"
        );
    }

    #[test]
    fn prewarm_entries_are_not_served_to_the_hotkey_path() {
        let mut c = cache(500);
        c.insert(1, v(&[1]), Origin::Prewarm, c.now());
        assert!(matches!(c.lookup(1, Origin::Hotkey), Lookup::OtherOrigin));
        // Left in place for its owner.
        assert!(matches!(c.lookup(1, Origin::Prewarm), Lookup::Hit(_)));
    }

    #[test]
    fn expiry_wins_over_origin_mismatch() {
        let mut c = cache(100);
        c.insert(1, v(&[1]), Origin::Prewarm, c.now());
        c.clock.advance(Duration::from_millis(101));
        assert!(matches!(c.lookup(1, Origin::Hotkey), Lookup::Miss));
        assert_eq!(c.len(), 0, "expired entry should be evicted");
    }

    #[test]
    fn has_fresh_ignores_origin_and_respects_ttl() {
        let mut c = cache(100);
        assert!(!c.has_fresh(1));
        c.insert(1, v(&[1]), Origin::Prewarm, c.now());
        assert!(c.has_fresh(1), "any origin counts as cached");
        c.clock.advance(Duration::from_millis(101));
        assert!(!c.has_fresh(1));
        assert_eq!(c.len(), 0, "expired entry should be evicted");
    }

    fn shared(ttl_ms: u64) -> (Mutex<CacheManager<Value, MockClock>>, MockClock) {
        let clock = MockClock::new();
        (
            Mutex::new(CacheManager::with_clock(ttl_ms, true, clock.clone())),
            clock,
        )
    }

    #[test]
    fn get_or_walk_walks_once_then_hits() {
        let (c, _) = shared(500);
        let mut walks = 0;
        let mut walk = || -> Result<Value, ()> {
            walks += 1;
            Ok(v(&[7]))
        };
        let (_, first) = get_or_walk(&c, 1, Origin::Hotkey, &mut walk).unwrap();
        let (value, second) = get_or_walk(&c, 1, Origin::Hotkey, &mut walk).unwrap();
        assert_eq!((first, second), (CacheUse::Miss, CacheUse::Hit));
        assert_eq!(&*value, &[7]);
        assert_eq!(walks, 1);
    }

    #[test]
    fn get_or_walk_rewalks_over_a_prewarm_entry() {
        let (c, _) = shared(500);
        let now = c.lock().now();
        c.lock().insert(1, v(&[1]), Origin::Prewarm, now);
        let (value, used) = get_or_walk(&c, 1, Origin::Hotkey, || Ok::<_, ()>(v(&[2]))).unwrap();
        assert_eq!(used, CacheUse::Rejected);
        assert_eq!(&*value, &[2]);
        // The hotkey path's own walk replaces the prewarm entry.
        assert!(matches!(c.lock().lookup(1, Origin::Hotkey), Lookup::Hit(_)));
    }

    #[test]
    fn get_or_walk_rewalks_after_expiry() {
        let (c, clock) = shared(100);
        get_or_walk(&c, 1, Origin::Hotkey, || Ok::<_, ()>(v(&[1]))).unwrap();
        clock.advance(Duration::from_millis(101));
        let (value, used) = get_or_walk(&c, 1, Origin::Hotkey, || Ok::<_, ()>(v(&[2]))).unwrap();
        assert_eq!(used, CacheUse::Miss);
        assert_eq!(&*value, &[2]);
    }

    #[test]
    fn get_or_walk_passes_errors_through_and_caches_nothing() {
        let (c, _) = shared(500);
        let r = get_or_walk(&c, 1, Origin::Hotkey, || Err::<Value, _>("walk failed"));
        assert_eq!(r.unwrap_err(), "walk failed");
        assert!(c.lock().is_empty());
    }

    #[test]
    fn get_or_walk_does_not_cache_an_empty_walk() {
        let (c, _) = shared(500);
        let (_, used) = get_or_walk(&c, 1, Origin::Hotkey, || Ok::<_, ()>(v(&[]))).unwrap();
        assert_eq!(used, CacheUse::Miss);
        assert!(c.lock().is_empty());
    }

    #[test]
    fn a_walk_that_started_earlier_never_replaces_a_newer_one() {
        let mut c = cache(500);
        let early = c.now();
        c.clock.advance(Duration::from_millis(20));
        let late = c.now();
        c.clock.advance(Duration::from_millis(250));
        assert!(c.insert(1, v(&[2]), Origin::Hotkey, late));
        assert!(!c.insert(1, v(&[1]), Origin::Prewarm, early));
        assert_eq!(c.get(1).as_deref(), Some(&[2][..]));
        let kept_out: Vec<u32> = c.take_evicted().iter().map(|v| v[0]).collect();
        assert_eq!(
            kept_out,
            vec![1],
            "the losing value is dropped outside the lock"
        );
    }

    #[test]
    fn a_walk_that_started_later_replaces_the_entry() {
        let mut c = cache(500);
        let early = c.now();
        assert!(c.insert(1, v(&[1]), Origin::Hotkey, early));
        c.clock.advance(Duration::from_millis(20));
        let late = c.now();
        assert!(c.insert(1, v(&[2]), Origin::Prewarm, late));
        assert!(matches!(c.lookup(1, Origin::Hotkey), Lookup::OtherOrigin));
        // Walks that started at the same moment: the last insert wins.
        assert!(c.insert(1, v(&[3]), Origin::Hotkey, late));
        assert_eq!(c.get(1).as_deref(), Some(&[3][..]));
    }

    #[test]
    fn an_expired_newer_entry_does_not_block_an_older_walk() {
        // The sweep runs first, so an expired entry never wins.
        let mut c = cache(100);
        let early = c.now();
        c.clock.advance(Duration::from_millis(10));
        let late = c.now();
        assert!(c.insert(1, v(&[2]), Origin::Hotkey, late));
        c.clock.advance(Duration::from_millis(150));
        assert!(c.insert(1, v(&[1]), Origin::Prewarm, early));
    }

    /// The Edge `repeat-press` race from the step 6 PR 1b benchmark: the
    /// pre-warm worker starts walking just before a press does, the
    /// press finishes first, and the pre-warm walk finishes after it.
    #[test]
    fn a_prewarm_walk_racing_a_press_leaves_the_press_entry() {
        let (c, clock) = shared(500);
        let prewarm_started = c.lock().now();
        clock.advance(Duration::from_millis(15));
        let (_, used) = get_or_walk(&c, 1, Origin::Hotkey, || {
            clock.advance(Duration::from_millis(250));
            Ok::<_, ()>(v(&[2]))
        })
        .unwrap();
        assert_eq!(used, CacheUse::Miss);
        clock.advance(Duration::from_millis(5));
        let stored = with_cache(&c, |c| {
            c.insert(1, v(&[1]), Origin::Prewarm, prewarm_started)
        });
        assert!(!stored);
        clock.advance(Duration::from_millis(300));
        let (value, used) = get_or_walk(&c, 1, Origin::Hotkey, || Ok::<_, ()>(v(&[9]))).unwrap();
        assert_eq!(
            used,
            CacheUse::Hit,
            "the next press uses the press's own walk"
        );
        assert_eq!(&*value, &[2]);
    }

    #[test]
    fn every_removal_hands_the_value_back_for_dropping() {
        let mut c = cache(100);
        c.put(1, v(&[1]));
        c.put(1, v(&[2])); // replaced
        c.put(2, v(&[3]));
        c.invalidate(2);
        c.put(3, v(&[4]));
        c.clock.advance(Duration::from_millis(101));
        let _ = c.get(3); // expired on lookup
        c.put(4, v(&[5])); // sweeps key 1
        c.reconfigure(100, false); // clears key 4
        let mut evicted: Vec<u32> = c.take_evicted().iter().map(|v| v[0]).collect();
        evicted.sort_unstable();
        assert_eq!(evicted, vec![1, 2, 3, 4, 5]);
        assert!(c.take_evicted().is_empty());
    }

    /// A value whose drop takes the cache lock, like a UIA element
    /// whose release re-enters the window-moved hook.
    #[derive(Clone)]
    struct LocksOnDrop {
        cache: Arc<Mutex<CacheManager<LocksOnDrop, MockClock>>>,
        dropped_unlocked: Arc<std::sync::atomic::AtomicUsize>,
        live: Arc<()>,
    }

    impl Cacheable for LocksOnDrop {
        fn is_empty(&self) -> bool {
            false
        }
    }

    impl Drop for LocksOnDrop {
        fn drop(&mut self) {
            // Only the last clone matters: that's when handles go.
            if Arc::strong_count(&self.live) == 1 && self.cache.try_lock().is_some() {
                self.dropped_unlocked
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    #[test]
    fn evicted_values_are_dropped_outside_the_lock() {
        let clock = MockClock::new();
        let cache = Arc::new(Mutex::new(CacheManager::with_clock(
            100,
            true,
            clock.clone(),
        )));
        let dropped_unlocked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let value = || LocksOnDrop {
            cache: Arc::clone(&cache),
            dropped_unlocked: Arc::clone(&dropped_unlocked),
            live: Arc::new(()),
        };
        with_cache(&cache, |c| c.insert(1, value(), Origin::Hotkey, c.now()));
        with_cache(&cache, |c| c.invalidate(1));
        with_cache(&cache, |c| c.insert(2, value(), Origin::Hotkey, c.now()));
        clock.advance(Duration::from_millis(101));
        get_or_walk(&cache, 3, Origin::Hotkey, || Ok::<_, ()>(value())).unwrap();
        let count = dropped_unlocked.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(count, 2, "both evicted values dropped with the lock free");
        // Break the cycle (entries hold the cache) so the test doesn't leak.
        cache.lock().clear();
        let _ = cache.lock().take_evicted();
    }

    #[test]
    fn cache_use_spells_the_telemetry_values() {
        assert_eq!(CacheUse::Hit.as_str(), "hit");
        assert_eq!(CacheUse::Miss.as_str(), "miss");
        assert_eq!(CacheUse::Rejected.as_str(), "hit_rejected");
    }
}
