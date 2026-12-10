//! SoapySDR source against the scripted mock device.

use std::sync::Arc;
use std::time::Duration;

use num_complex::Complex;
use tokio::sync::broadcast::error::RecvError;
use zeta_core::job::JobState;
use zeta_core::node::{Node, NodeConfig};
use zeta_core::ops::{JobKind, Op};
use zeta_core::port::{
    Input, IqBlock, IqReceiver, Port, PortError, Sc16Block, Sc16Receiver, Tuning, sc16_to_cf32,
};
use zeta_core::stage::{Backend, PassthroughStage, StageRegistry};
use zeta_core::types::{Claim, Depth, Hz, SourceId};
use zeta_source_soapy::SoapySource;
use zeta_source_soapy::device::WireFormat;
use zeta_source_soapy::mock::{MockDevice, MockRead, STALE, STALE_SC16, UNSETTLED, UNSETTLED_SC16};
use zeta_source_soapy::source::{MAX_AHEAD_NS, MAX_OVERFLOW_RUN, MAX_RESTARTS};

fn tuning(center: u64, bw: u64) -> Tuning {
    Tuning {
        center_hz: Hz(center),
        bandwidth_hz: Hz(bw),
    }
}

/// A source whose tunes settle at once, so an opened stream drops nothing of
/// the scripted reads these tests count (the settle has its own tests, at the
/// end).
fn source(dev: &Arc<MockDevice>) -> Arc<SoapySource> {
    Arc::new(at_once(
        SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap(),
    ))
}

fn at_once(src: SoapySource) -> SoapySource {
    src.with_settle(Duration::ZERO)
}

fn samples(n: usize) -> Vec<MockRead> {
    vec![MockRead::Samples(16_384); n]
}

async fn wait_until(ms: u64, mut f: impl FnMut() -> bool) -> bool {
    for _ in 0..ms / 10 {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    f()
}

async fn next_block(rx: &mut IqReceiver) -> IqBlock {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match rx.recv().await {
                Ok(b) => return b,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => panic!("soapy stream closed"),
            }
        }
    })
    .await
    .expect("a block within 3 s")
}

/// The reader thread's last act is `deactivate`; wait up to 500 ms for it.
async fn assert_deactivated(dev: &MockDevice) {
    let done = wait_until(500, || {
        dev.calls()
            .iter()
            .rfind(|c| *c != "drop")
            .map(String::as_str)
            == Some("deactivate")
    })
    .await;
    assert!(done, "{:?}", dev.calls());
}

/// A retune that fails has closed the stream already, so there is nothing to
/// abandon: the reader's last device call is `last`, and none follows.
async fn assert_ended_at(dev: &MockDevice, last: &str) {
    let done = wait_until(500, || {
        dev.calls()
            .iter()
            .rfind(|c| *c != "drop")
            .is_some_and(|c| c == last)
    })
    .await;
    assert!(done, "{:?}", dev.calls());
    assert!(!dev.calls().contains(&"deactivate".to_string()));
}

/// The reader thread's last act on a lost device is `abandon`; wait for it.
async fn assert_abandoned(dev: &MockDevice) {
    let done = wait_until(500, || {
        dev.calls()
            .iter()
            .rfind(|c| *c != "drop")
            .map(String::as_str)
            == Some("abandon")
    })
    .await;
    assert!(done, "{:?}", dev.calls());
}

fn end_ns(b: &IqBlock) -> u64 {
    b.t0.0 + (b.samples.len() as u128 * 1_000_000_000 / u128::from(b.sample_rate_hz.0)) as u64
}

fn now_ns() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

/// The device calls so far, without the `drop` a dropped stream may record.
fn calls_without_drops(dev: &MockDevice) -> Vec<String> {
    dev.calls().into_iter().filter(|c| c != "drop").collect()
}

fn open_rx_count(dev: &MockDevice) -> usize {
    dev.calls()
        .iter()
        .filter(|c| c.starts_with("open_rx"))
        .count()
}

#[tokio::test]
async fn tune_sets_frequency_and_smallest_rate() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(2)));
    let src = source(&dev);
    let _rx = src.subscribe();
    let got = src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    assert_eq!(got, tuning(100_000_000, 1_000_000));
    assert_eq!(src.current(), Some(got));
    let opened = [
        "set_sample_rate(1000000)",
        "set_frequency(100000000)",
        "open_rx(Cs8)",
        "activate",
    ];
    assert_eq!(dev.calls(), opened);
    assert_eq!(src.tune(tuning(100_000_000, 12_500)).await.unwrap(), got);
    assert_eq!(dev.calls(), opened, "an unchanged band touches nothing");
}

#[tokio::test]
async fn tune_applies_ppm_to_the_hardware_and_reports_the_requested_centre() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(2)));
    let src = Arc::new(
        at_once(SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap())
            .with_ppm(3.4),
    );
    let mut rx = src.subscribe();
    let got = src.tune(tuning(146_975_000, 12_500)).await.unwrap();
    assert_eq!(got.center_hz, Hz(146_975_000));
    assert!(
        dev.calls()
            .contains(&"set_frequency(146975500)".to_string())
    );
    assert_eq!(src.current().unwrap().center_hz, Hz(146_975_000));
    let b = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(b.center_hz, Hz(146_975_000));
    // A live retune applies the same correction.
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    assert!(
        dev.calls()
            .contains(&"set_frequency(100000340)".to_string())
    );
    assert_eq!(src.current().unwrap().center_hz, Hz(100_000_000));
}

#[tokio::test]
async fn tune_out_of_range_names_field() {
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = source(&dev);
    let Err(PortError::OutOfRange { field, value, .. }) =
        src.tune(tuning(500_000, 1_000_000)).await
    else {
        panic!("expected OutOfRange")
    };
    assert_eq!((field, value), ("center_hz", 500_000));
    let Err(PortError::OutOfRange { field, max, .. }) =
        src.tune(tuning(100_000_000, 25_000_000)).await
    else {
        panic!("expected OutOfRange")
    };
    assert_eq!((field, max), ("bandwidth_hz", 20_000_000));
    assert!(dev.calls().is_empty(), "{:?}", dev.calls());
}

#[tokio::test]
async fn device_failure_names_the_call() {
    let dev = Arc::new(MockDevice::hackrf_like().fail_on("set_frequency", "PLL unlocked"));
    let src = source(&dev);
    let Err(PortError::Io(m)) = src.tune(tuning(100_000_000, 1_000_000)).await else {
        panic!("expected Io")
    };
    assert!(
        m.contains("set_frequency") && m.contains("PLL unlocked"),
        "{m}"
    );
    assert_eq!(src.current(), None);
}

#[tokio::test]
async fn blocks_have_contiguous_t0_from_sample_count() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(3)));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    let mut blocks = Vec::new();
    for _ in 0..3 {
        blocks.push(next_block(&mut rx).await);
    }
    for w in blocks.windows(2) {
        assert_eq!(w[1].t0.0 - w[0].t0.0, 16_384_000);
    }
    for b in &blocks {
        assert_eq!(b.sample_rate_hz, Hz(1_000_000));
        assert_eq!(b.center_hz, Hz(100_000_000));
        assert_eq!(b.samples.len(), 16_384);
    }
}

#[tokio::test]
async fn overflow_reanchors_without_going_backwards() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(vec![
        MockRead::Samples(16_384),
        MockRead::Overflow,
        MockRead::Samples(16_384),
    ]));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    let a = next_block(&mut rx).await;
    let b = next_block(&mut rx).await;
    assert!(b.t0.0 >= end_ns(&a), "{} < {}", b.t0.0, end_ns(&a));
    assert_eq!(src.overflows(), 1);
}

#[tokio::test]
async fn retune_rate_change_reopens_the_stream() {
    // Timeouts keep the reader alive (but not faulted) while the test retunes.
    let mut reads = samples(1);
    reads.extend([MockRead::Timeout, MockRead::Timeout]);
    reads.extend(samples(2));
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    let first = next_block(&mut rx).await;
    assert_eq!(first.sample_rate_hz, Hz(1_000_000));
    let got = src.tune(tuning(101_000_000, 2_000_000)).await.unwrap();
    assert_eq!(got, tuning(101_000_000, 2_000_000));
    let calls = calls_without_drops(&dev);
    assert_eq!(
        calls[calls.len() - 4..],
        [
            "set_sample_rate(2000000)",
            "set_frequency(101000000)",
            "open_rx(Cs8)",
            "activate"
        ]
    );
    assert!(!calls.contains(&"deactivate".to_string()), "{calls:?}");
    // The old stream is closed before the device is reconfigured.
    let all = dev.calls();
    let at = |c: &str| all.iter().rposition(|x| x == c).unwrap();
    assert!(
        at("drop") < at("set_sample_rate(2000000)"),
        "stream closed first: {all:?}"
    );
    let next = next_block(&mut rx).await;
    assert_eq!(next.sample_rate_hz, Hz(2_000_000));
    assert_eq!(next.center_hz, Hz(101_000_000));
    assert!(next.t0.0 >= end_ns(&first));

    // Centre only: one set_frequency, no stream restart.
    src.tune(tuning(102_000_000, 2_000_000)).await.unwrap();
    let calls = calls_without_drops(&dev);
    assert_eq!(calls.last().unwrap(), "set_frequency(102000000)");
    assert_eq!(calls.iter().filter(|c| *c == "activate").count(), 2);
    assert_eq!(open_rx_count(&dev), 2);
}

#[tokio::test]
async fn fast_blocks_restart_the_stream_and_stay_near_the_clock() {
    // 1 MHz, block_len 16 384: 150 instant blocks = 2.46 s of samples in ~0 s.
    // Then 120 Slow(16384, 20) blocks: about real time, while the clock catches up.
    let mut reads = samples(150);
    reads.extend(std::iter::repeat_n(MockRead::Slow(16_384, 20), 120));
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    let mut blocks = Vec::new();
    // When each block arrived: the catch-up shows as a pause of about 2 s.
    let mut arrived = Vec::new();
    // The burst may outrun the broadcast; lagged blocks were sent all the same.
    let mut lagged = 0u64;
    // The catch-up after the restart sends nothing for about 2 s.
    loop {
        match tokio::time::timeout(Duration::from_millis(3000), rx.recv()).await {
            Ok(Ok(b)) => {
                let now = now_ns();
                assert!(
                    end_ns(&b) <= now + MAX_AHEAD_NS + 100_000_000,
                    "block {} ms ahead",
                    (end_ns(&b) - now) / 1_000_000
                );
                assert_eq!(src.fault(), None);
                blocks.push(b);
                arrived.push(std::time::Instant::now());
            }
            Ok(Err(RecvError::Lagged(n))) => lagged += n,
            _ => break,
        }
    }
    // The burst stopped at the guard (about 122 blocks, 2 s of samples); the
    // slow blocks after the catch-up came through.
    let pause = arrived
        .windows(2)
        .position(|w| w[1].duration_since(w[0]) > Duration::from_secs(1))
        .expect("a catch-up pause");
    let burst = pause as u64 + 1 + lagged;
    assert!(
        (100..150).contains(&burst),
        "{burst} burst blocks ({lagged} lagged)"
    );
    assert!(blocks.len() > pause + 1, "no block after the restart");
    assert_eq!(open_rx_count(&dev), 2);
    assert_eq!(src.stats().unwrap().restarts, 1);
    // Monotonic across the restart.
    assert!(blocks.windows(2).all(|w| w[1].t0.0 >= end_ns(&w[0])));
}

#[tokio::test]
async fn slow_reads_never_restart_the_stream() {
    // 40 blocks of 16 384 at 1 MHz delivered every 30 ms: behind the clock, never ahead.
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(vec![MockRead::Slow(16_384, 30); 40]));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    for _ in 0..40 {
        next_block(&mut rx).await;
    }
    assert_eq!(src.stats().unwrap().restarts, 0);
    assert_eq!(open_rx_count(&dev), 1);
}

#[tokio::test]
async fn too_many_restarts_fault_the_source() {
    // Reads of 16.4 ms of samples every ~1 ms run ahead of the clock again
    // after every catch-up (about 2 s of discarded reads), so the guard trips
    // once per ~2.1 s until the restarts in the window fault the source.
    let dev =
        Arc::new(MockDevice::hackrf_like().with_reads(vec![MockRead::Slow(16_384, 1); 30_000]));
    let src = source(&dev);
    let _rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert!(
        wait_until(20_000, || src.fault().is_some()).await,
        "no fault"
    );
    let fault = src.fault().unwrap();
    assert!(fault.contains("faster than"), "{fault}");
    assert!(src.stats().unwrap().restarts > MAX_RESTARTS as u64);
}

#[tokio::test]
async fn retune_failure_names_the_call_and_faults() {
    let mut reads = samples(1);
    reads.extend([MockRead::Timeout, MockRead::Timeout]);
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    dev.fail_next("set_sample_rate", "rate rejected");
    let Err(PortError::Io(m)) = src.tune(tuning(100_000_000, 2_000_000)).await else {
        panic!("expected Io")
    };
    assert!(
        m.contains("set_sample_rate(2000000)") && m.contains("rate rejected"),
        "{m}"
    );
    assert!(src.fault().unwrap().contains("rate rejected"));
    // A failed device call in a retune is a lost device: abandon, not deactivate.
    assert_ended_at(&dev, "set_sample_rate(2000000)").await;
    assert!(!dev.calls().contains(&"deactivate".to_string()));
}

#[tokio::test]
async fn device_loss_during_a_retune_abandons_the_stream() {
    let mut reads = samples(1);
    reads.extend([MockRead::Timeout, MockRead::Timeout]);
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    dev.fail_next("set_sample_rate", "LIBUSB_ERROR_NO_DEVICE");
    let e = src.tune(tuning(100_000_000, 2_000_000)).await.unwrap_err();
    assert!(e.to_string().contains("LIBUSB_ERROR_NO_DEVICE"), "{e}");
    let fault = src.fault().unwrap();
    assert!(fault.contains("set_sample_rate"), "{fault}");
    assert_ended_at(&dev, "set_sample_rate(2000000)").await;
    assert!(!dev.calls().contains(&"deactivate".to_string()));
    let calls = dev.calls().len();
    let e = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
    assert_eq!(dev.calls().len(), calls, "no device call after the loss");
}

#[tokio::test]
async fn vanished_device_faults_source_fails_jobs_and_is_never_touched_again() {
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = source(&dev);
    let (node, _dir) = node_with(src.clone()).await;
    node.apply(passthrough()).await.unwrap();
    let mut reads = samples(3);
    reads.push(MockRead::Gone("LIBUSB_ERROR_NO_DEVICE".into()));
    dev.push_reads(reads);
    let reason = wait_failed(&node, 1_000).await;
    assert!(
        reason.starts_with("source sdr0: read failed") && reason.contains("NO_DEVICE"),
        "{reason}"
    );
    assert_abandoned(&dev).await;
    assert!(!dev.calls().contains(&"deactivate".to_string()));
    assert!(
        dev.calls_after_gone().is_empty(),
        "{:?}",
        dev.calls_after_gone()
    );
    let e = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
    let e = src.set_gain(Some(10.0)).await.unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
    assert!(src.fault().unwrap().contains("NO_DEVICE"));
    assert!(dev.calls_after_gone().is_empty());
}

#[tokio::test]
async fn a_tune_queued_when_the_reader_loses_the_device_never_touches_it() {
    // One block, then timeouts: nine reads in, the tenth read's timeout would
    // fault the source as quiet. A rate-changing tune sent now is queued as the
    // reader exits lost, and its command is dropped, not applied.
    let mut reads = samples(1);
    reads.extend(vec![MockRead::Timeout; 20]);
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let _rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert!(wait_until(2_000, || src.read_timeouts() == 9).await);
    let r = src.tune(tuning(100_000_000, 2_000_000)).await;
    assert!(r.is_err());
    assert!(wait_until(2_000, || src.fault().is_some()).await);
    let e = src.tune(tuning(100_000_000, 2_000_000)).await.unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
    assert!(src.fault().is_some(), "the fault is kept");
    let opens = dev
        .calls()
        .iter()
        .filter(|c| c.starts_with("open_rx"))
        .count();
    assert_eq!(opens, 1, "{:?}", dev.calls());
}

#[tokio::test]
async fn a_failed_guard_restart_loses_the_device() {
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = source(&dev);
    let _rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    // 150 instant blocks run 2.4 s ahead: the guard reopens, and that fails.
    dev.fail_next("open_rx", "LIBUSB_ERROR_NO_DEVICE");
    dev.push_reads(samples(150));
    assert!(wait_until(2_000, || src.fault().is_some_and(|f| f.contains("open_rx"))).await);
    assert_ended_at(&dev, "open_rx(Cs8)").await;
    let e = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
}

#[tokio::test]
async fn an_overflow_storm_faults_the_source() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(vec![MockRead::Overflow; 1_000]));
    let src = source(&dev);
    let _rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert!(
        wait_until(2_000, || src
            .fault()
            .is_some_and(|f| f.contains("overflow storm")))
        .await
    );
    assert_eq!(src.stats().unwrap().overflows, u64::from(MAX_OVERFLOW_RUN));
    assert_abandoned(&dev).await;
    let e = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
}

#[tokio::test]
async fn interleaved_overflows_never_fault() {
    let mut reads = Vec::new();
    for _ in 0..300 {
        // Paced at the 1 MHz rate so the clock guard never trips.
        reads.extend([MockRead::Overflow, MockRead::Slow(16_384, 20)]);
    }
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    for _ in 0..300 {
        next_block(&mut rx).await;
    }
    assert_eq!(src.stats().unwrap().overflows, 300);
    assert_eq!(src.fault(), None);
}

#[tokio::test]
async fn retune_timeout_faults_and_next_tune_reopens() {
    let mut reads = samples(1);
    reads.extend(vec![MockRead::Timeout; 3]);
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    // The reader takes the retune between reads, and a read that times out
    // holds it 100 ms: the timeout is five of those, so the reader is inside
    // the slow call, not still in its read, when the timeout fires.
    let src = Arc::new(
        at_once(SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap())
            .with_retune_timeout(Duration::from_millis(500)),
    );
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    dev.delay_next("set_frequency", 800);
    let Err(PortError::Io(m)) = src.tune(tuning(101_000_000, 1_000_000)).await else {
        panic!("expected Io")
    };
    assert_eq!(m, "soapy retune timed out");
    assert_eq!(src.fault().as_deref(), Some("soapy retune timed out"));
    // The reader still applies the late retune; `current` follows the device.
    assert!(
        wait_until(2_000, || src.current()
            == Some(tuning(101_000_000, 1_000_000)))
        .await,
        "{:?}",
        src.current()
    );
    // Faulted: the old band is not short-circuited but reopened.
    let opens = |d: &MockDevice| d.calls().iter().filter(|c| *c == "activate").count();
    let got = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert_eq!(got, tuning(100_000_000, 1_000_000));
    assert_eq!(src.current(), Some(got));
    assert_eq!(src.fault(), None);
    assert_eq!(opens(&dev), 2);
}

#[tokio::test]
async fn t0_monotonic_across_reopen() {
    // Forty instant blocks run 655 ms ahead of the wall clock, then a retune
    // times out (a fault that is not a device loss), and the next tune reopens
    // while the lead is still ahead: the new anchor must carry `last_end`.
    let mut reads = samples(40);
    reads.extend(vec![MockRead::Timeout; 5]);
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = Arc::new(
        at_once(SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap())
            .with_retune_timeout(Duration::from_millis(20)),
    );
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    let mut last = None;
    for _ in 0..40 {
        last = Some(next_block(&mut rx).await);
    }
    let last = last.unwrap();
    dev.delay_next("set_frequency", 30);
    assert!(src.tune(tuning(101_000_000, 1_000_000)).await.is_err());
    assert!(src.fault().is_some());
    dev.push_reads(samples(1));
    // The tune joins the stopped reader itself, so no wait is added.
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert!(
        now_ns() < end_ns(&last),
        "the reopen must happen inside the lead window"
    );
    let b = next_block(&mut rx).await;
    assert!(b.t0.0 >= end_ns(&last), "{} < {}", b.t0.0, end_ns(&last));
}

#[tokio::test]
async fn a_call_waiting_on_the_gate_does_not_touch_a_device_lost_meanwhile() {
    let mut reads = samples(1);
    reads.extend(vec![MockRead::Timeout; 5]);
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    // The first retune holds the gate while the reader is in a slow device
    // call that then fails; the second tune and a gain wait on the gate.
    dev.delay_next("set_sample_rate", 200);
    dev.fail_next("set_sample_rate", "LIBUSB_ERROR_NO_DEVICE");
    let first = {
        let src = src.clone();
        tokio::spawn(async move { src.tune(tuning(100_000_000, 2_000_000)).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = {
        let src = src.clone();
        tokio::spawn(async move { src.tune(tuning(100_000_000, 1_000_000)).await })
    };
    let gain = {
        let src = src.clone();
        tokio::spawn(async move { src.set_gain(Some(10.0)).await })
    };
    assert!(first.await.unwrap().is_err());
    let e = second.await.unwrap().unwrap_err();
    assert!(
        e.to_string().contains("device lost") && e.to_string().contains("NO_DEVICE"),
        "{e}"
    );
    let e = gain.await.unwrap().unwrap_err();
    assert!(e.to_string().contains("device lost"), "{e}");
    assert!(src.fault().is_some(), "the fault is kept");
    assert_ended_at(&dev, "set_sample_rate(2000000)").await;
    let calls = dev.calls();
    assert!(
        !calls.iter().any(|c| c.starts_with("set_gain")),
        "{calls:?}"
    );
    assert_eq!(
        calls.iter().filter(|c| c.starts_with("open_rx")).count(),
        1,
        "{calls:?}"
    );
}

async fn node_with(src: Arc<SoapySource>) -> (Node, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut reg = StageRegistry::new();
    reg.register(Arc::new(PassthroughStage::new()));
    let cfg = NodeConfig {
        source_positions: Default::default(),
        sets_dir: None,
        burst_policy: Default::default(),
        bursts_dir: None,
        state_dir: dir.path().join("state"),
        ring_seconds: 2.0,
        ring_budget_bytes: u64::MAX,
        scan_dwell_ms: zeta_core::ops::SCAN_DWELL_MS,
        backends: vec![Backend::Cpu],
        resume: true,
        owns_state_dir: true,
        bank_factory: None,
        modes_dir: None,
        handlers_dir: None,
    };
    let port: Arc<dyn Port> = src;
    (Node::open(cfg, reg, vec![port]).await.unwrap(), dir)
}

fn passthrough() -> Op {
    Op::JobStart {
        options: Default::default(),
        kind: JobKind::Passthrough,
        source: SourceId("sdr0".into()),
        center_hz: Hz(100_000_000),
        bandwidth_hz: Hz(1_000_000),
        deviation_hz: None,
        sideband: None,
        dwell_ms: None,
        average: None,
        bits: None,
        method: None,
        bin_hz: None,
        audio_policy: None,
        speech_level: None,
        dwell_scale: None,
        elastic: false,
        replace: vec![],
        handler: None,
        needs: vec![],
        beside: None,
        choose: None,
    }
}

async fn wait_failed(node: &Node, ms: u64) -> String {
    let mut state = JobState::Running;
    wait_until(ms, || {
        state = node.job_list()[0].state.clone();
        state != JobState::Running
    })
    .await;
    match state {
        JobState::Failed { reason } => reason,
        s => panic!("expected Failed, got {s:?}"),
    }
}

#[tokio::test]
async fn unplug_mid_stream_fails_job() {
    // Empty script (100 ms timeouts) until the job runs, then the unplug.
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = source(&dev);
    let (node, _dir) = node_with(src.clone()).await;
    node.apply(passthrough()).await.unwrap();
    assert_eq!(node.job_list()[0].state, JobState::Running);
    let mut reads = samples(5);
    reads.push(MockRead::Fatal("LIBUSB_ERROR_NO_DEVICE".into()));
    dev.push_reads(reads);
    let reason = wait_failed(&node, 1_000).await;
    assert!(
        reason.contains("source sdr0: read failed") && reason.contains("LIBUSB_ERROR_NO_DEVICE"),
        "{reason}"
    );
    assert_abandoned(&dev).await;
    assert!(!dev.calls().contains(&"deactivate".to_string()));

    // No samples after two blocks: the mock times out (100 ms each) forever.
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(2)));
    let src = source(&dev);
    let (node, _dir) = node_with(src.clone()).await;
    node.apply(passthrough()).await.unwrap();
    let reason = wait_failed(&node, 2_000).await;
    assert!(reason.contains("no samples for 1000 ms"), "{reason}");
}

/// Ruling R5: the fault is set before the stream is abandoned, and a lost
/// device is not reopened by a tune: the fault stays and the tune says why.
#[tokio::test]
async fn fault_is_set_before_abandon_and_a_tune_on_a_lost_device_is_refused() {
    let dev = Arc::new(
        MockDevice::hackrf_like().with_reads(vec![MockRead::Fatal("LIBUSB_ERROR_IO".into())]),
    );
    let src = source(&dev);
    let _rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    let probe = src.clone();
    let dev2 = dev.clone();
    // Whenever `abandon` is visible, the fault must already be.
    assert!(
        wait_until(1_000, || {
            let closed = dev2.calls().iter().any(|c| c == "abandon");
            if closed {
                assert!(probe.fault().is_some(), "abandoned before the fault");
            }
            closed
        })
        .await
    );
    assert!(
        src.fault()
            .unwrap()
            .contains("read failed: LIBUSB_ERROR_IO")
    );
    let calls = dev.calls().len();
    let e = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap_err();
    assert!(
        e.to_string().contains("device lost") && e.to_string().contains("LIBUSB_ERROR_IO"),
        "{e}"
    );
    assert!(src.fault().is_some(), "a refused tune keeps the fault");
    assert_eq!(dev.calls().len(), calls);
}

#[tokio::test]
async fn reader_exits_when_source_dropped() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(1)));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    drop(src);
    assert_deactivated(&dev).await;
    // The reader's sender clone is gone with it: the stream ends.
    let end = tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            match rx.recv().await {
                Err(RecvError::Closed) => break,
                _ => continue,
            }
        }
    })
    .await;
    assert!(end.is_ok(), "stream not closed after drop");
}

/// `close` returns only once the reader has deactivated and closed its stream, so a worker
/// that exits right after it leaves no native call in flight while the process tears
/// the driver down (dropping the source only asks the reader to stop).
#[tokio::test]
async fn close_returns_once_the_stream_is_closed() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(64)));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    src.close().await;
    let calls = dev.calls();
    assert_eq!(
        calls[calls.len() - 2..],
        ["deactivate", "drop"],
        "{calls:?}"
    );
    assert_eq!(src.current(), None);
}

#[tokio::test]
async fn reader_exits_without_receivers() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(64)));
    let src = source(&dev);
    let rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    drop(rx);
    assert_deactivated(&dev).await;
    assert_eq!(src.fault(), None, "no receivers is not a fault");
    // A dead reader is restarted by the next tune even on the same band.
    let _rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert_eq!(dev.calls().iter().filter(|c| *c == "activate").count(), 2);
}

#[tokio::test]
async fn measured_rate_is_reported() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(4)));
    let src = source(&dev);
    let mut rx = src.subscribe();
    assert_eq!(src.measured_rate_hz(), None);
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    for _ in 0..4 {
        next_block(&mut rx).await;
    }
    let r = src.measured_rate_hz().expect("a measured rate");
    assert!(r.is_finite() && r > 0.0, "{r}");
}

#[test]
fn uhd_source_asserts_the_range_at_the_maximum_clock() {
    // A B210's driver key is its device type, and it refuses rates past its clock.
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_driver("b200")
            .with_rate_follow(16e6, 61.44e6)
            .refusing_above_ceiling(),
    );
    let src = source(&dev);
    assert_eq!(
        src.capabilities().max_bandwidth_hz,
        Claim::Asserted(Hz(61_440_000))
    );
    // Or the args say uhd whatever the key.
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_driver("custom")
            .with_rate_follow(16e6, 61.44e6),
    );
    let src =
        SoapySource::with_device_args(SourceId("sdr0".into()), dev.clone(), "driver=uhd,type=b200")
            .unwrap();
    assert_eq!(
        src.capabilities().max_bandwidth_hz,
        Claim::Asserted(Hz(61_440_000))
    );
    let dev = Arc::new(MockDevice::hackrf_like().with_rate_follow(16e6, 61.44e6));
    let src = source(&dev);
    assert_eq!(
        src.capabilities().max_bandwidth_hz,
        Claim::Asserted(Hz(16_000_000))
    );
    assert_eq!(dev.range_reads(), 1, "a non-uhd device is probed once");
}

/// A B210 at its 61.44 MHz master clock: the device divides the clock by an
/// integer, so only the ladder's rungs come back as asked.
fn b210() -> MockDevice {
    MockDevice::hackrf_like()
        .with_driver("b200")
        .with_uhd_decimation(61.44e6)
}

fn rate_calls(dev: &MockDevice, from: usize) -> Vec<String> {
    dev.calls()[from..]
        .iter()
        .filter(|c| c.starts_with("set_sample_rate"))
        .cloned()
        .collect()
}

#[tokio::test]
async fn uhd_tune_asks_only_for_ladder_rates() {
    let dev = Arc::new(b210().with_reads(samples(1)));
    let src = source(&dev);
    let mut rx = src.subscribe();
    let probed = dev.calls().len();
    let got = src.tune(tuning(100_000_000, 200_000)).await.unwrap();
    assert_eq!(got, tuning(100_000_000, 204_800));
    assert_eq!(src.current(), Some(got));
    assert_eq!(rate_calls(&dev, probed), ["set_sample_rate(204800)"]);
    assert_eq!(next_block(&mut rx).await.sample_rate_hz, Hz(204_800));
}

#[tokio::test]
async fn actual_rate_below_the_band_retries_once_then_refuses() {
    // 25 % short: 204 800 reads 153 600; the retry asks the next rung above
    // the request, 240 000 (N 256: no N in 257..300 divides 2^15 * 3 * 5^4),
    // which reads 180 000.
    let want = "soapy: device gives 180000 Hz for 240000 Hz, below the 200000 Hz band";
    let dev = Arc::new(b210().with_rate_shortfall(0.25));
    let src = source(&dev);
    let probed = dev.calls().len();
    let Err(PortError::Unsupported(m)) = src.tune(tuning(100_000_000, 200_000)).await else {
        panic!("expected Unsupported")
    };
    assert_eq!(m, want);
    assert_eq!(
        rate_calls(&dev, probed),
        ["set_sample_rate(204800)", "set_sample_rate(240000)"]
    );
    assert_eq!(src.current(), None);
    assert_eq!(src.fault(), None, "a refused rate is not a device fault");

    let (node, _dir) = node_with(src.clone()).await;
    let mut op = passthrough();
    if let Op::JobStart { bandwidth_hz, .. } = &mut op {
        *bandwidth_hz = Hz(200_000);
    }
    let err = node.apply(op).await.expect_err("the job cannot start");
    assert!(err.to_string().contains(want), "{err}");
    assert_eq!(src.current(), None);
    // Refused before the stream opens: the device was never tuned or opened.
    let calls = dev.calls();
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("set_frequency") || c.starts_with("open_rx")),
        "{calls:?}"
    );
}

#[tokio::test]
async fn a_retry_a_rung_up_rescues_the_tune() {
    // 10 % short: 204 800 reads 184 320; the retry at 240 000 reads 216 000,
    // which covers the 200 000 Hz band.
    let dev = Arc::new(b210().with_rate_shortfall(0.1).with_reads(samples(1)));
    let src = source(&dev);
    let _rx = src.subscribe();
    let probed = dev.calls().len();
    let got = src.tune(tuning(100_000_000, 200_000)).await.unwrap();
    assert_eq!(got, tuning(100_000_000, 216_000));
    assert_eq!(src.current().map(|c| c.bandwidth_hz), Some(Hz(216_000)));
    assert_eq!(src.fault(), None);
    assert_eq!(
        rate_calls(&dev, probed),
        ["set_sample_rate(204800)", "set_sample_rate(240000)"]
    );
}

#[tokio::test]
async fn a_refused_retune_keeps_the_capture_it_had() {
    let mut reads = samples(1);
    reads.extend([MockRead::Timeout, MockRead::Timeout]);
    reads.extend(samples(2));
    let dev = Arc::new(b210().with_reads(reads));
    let src = source(&dev);
    let mut rx = src.subscribe();
    let was = src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    assert_eq!(was, tuning(100_000_000, 1_024_000));
    next_block(&mut rx).await;
    // The next two reads of the rate come back 10 % short: 2 457 600 reads
    // 2 211 840; the retry, the next rung above the request (N 24), asks
    // 2 560 000 and reads 2 304 000, still short of 2 400 000.
    dev.shortfall_next(0.1, 2);
    let from = calls_without_drops(&dev).len();
    let Err(PortError::Unsupported(m)) = src.tune(tuning(101_000_000, 2_400_000)).await else {
        panic!("expected Unsupported")
    };
    assert_eq!(
        m,
        "soapy: device gives 2304000 Hz for 2560000 Hz, below the 2400000 Hz band"
    );
    assert_eq!(src.current(), Some(was));
    assert_eq!(src.fault(), None);
    assert_eq!(
        calls_without_drops(&dev)[from..],
        [
            "set_sample_rate(2457600)",
            "set_sample_rate(2560000)",
            "set_sample_rate(1024000)",
            "open_rx(Cs8)",
            "activate"
        ]
    );
    let b = next_block(&mut rx).await;
    assert_eq!(
        (b.sample_rate_hz, b.center_hz),
        (Hz(1_024_000), Hz(100_000_000))
    );
}

#[tokio::test]
async fn non_uhd_rates_keep_the_quantum() {
    // A HackRF's range starts at 2 MHz; its rates stay on the 100 kHz quantum.
    let dev =
        Arc::new(
            MockDevice::hackrf_like().with_rates(vec![zeta_source_soapy::device::RangeHz {
                min_hz: 2e6,
                max_hz: 20e6,
                step_hz: 0.0,
            }]),
        );
    let src = source(&dev);
    let _rx = src.subscribe();
    let got = src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    assert_eq!(got, tuning(100_000_000, 2_000_000));
    let got = src.tune(tuning(100_000_000, 2_345_678)).await.unwrap();
    assert_eq!(got, tuning(100_000_000, 2_400_000));
    assert_eq!(
        rate_calls(&dev, 0),
        ["set_sample_rate(2000000)", "set_sample_rate(2400000)"]
    );
}

/// A gain change and a retune issued back to back reach the device in order
/// through the reader, and the ack carries the new gain.
#[tokio::test]
async fn gain_and_retune_keep_their_order_on_the_reader() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(400)));
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    next_block(&mut rx).await;
    let from = dev.calls().len();
    let (gain, tuned) = tokio::join!(
        src.set_gain(Some(30.0)),
        src.tune(tuning(101_000_000, 12_500))
    );
    let gain = gain.unwrap();
    tuned.unwrap();
    assert_eq!(
        dev.calls()[from..],
        [
            "set_gain_mode(false)",
            "set_gain(30)",
            "set_frequency(101000000)"
        ]
    );
    assert_eq!(gain.db, Some(30.0));
    assert!(!gain.automatic);
    assert_eq!(src.gain().unwrap().db, Some(30.0));
    // Applied by the reader thread, not on the caller's.
    let gain_threads: Vec<String> = dev
        .call_threads()
        .into_iter()
        .filter(|(c, _)| c.starts_with("set_gain"))
        .map(|(_, t)| t)
        .collect();
    assert_eq!(gain_threads, ["soapy-sdr0", "soapy-sdr0"]);
    // Automatic gain through the live reader too.
    let auto = src.set_gain(None).await.unwrap();
    assert_eq!((auto.db, auto.automatic), (None, true));
    assert_eq!(dev.calls().last().unwrap(), "set_gain_mode(true)");
    assert_eq!(src.gain(), Some(auto));
}

fn slow_source(dev: &Arc<MockDevice>, timeout_ms: u64) -> Arc<SoapySource> {
    Arc::new(
        at_once(SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap())
            .with_retune_timeout(Duration::from_millis(timeout_ms)),
    )
}

/// A faulted reader still inside a device call (a retune that timed out): the
/// gain waits for it to end, then goes straight to the device, never
/// overlapping the reader's call.
#[tokio::test]
async fn gain_on_a_faulted_reader_goes_straight_to_the_device() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(400)));
    let src = slow_source(&dev, 200);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    next_block(&mut rx).await;
    dev.delay_next("set_frequency", 300);
    let e = src.tune(tuning(101_000_000, 12_500)).await.unwrap_err();
    assert!(e.to_string().contains("retune timed out"), "{e}");
    assert!(src.fault().is_some());
    let g = src.set_gain(Some(20.0)).await.unwrap();
    assert_eq!(g.db, Some(20.0));
    assert_eq!(dev.overlaps(), 0, "{:?}", dev.call_threads());
    let calls: Vec<(String, String)> = dev.call_threads();
    let n = calls.len();
    assert_eq!(calls[n - 3].0, "set_frequency(101000000)");
    assert_eq!(calls[n - 3].1, "soapy-sdr0");
    assert_eq!(calls[n - 1].0, "set_gain(20)");
    assert_ne!(calls[n - 1].1, "soapy-sdr0", "applied directly");
    assert_eq!(src.gain().unwrap().db, Some(20.0));
    // The reader has ended (it deactivated before the gain): direct at once.
    let deactivated = dev.calls().iter().position(|c| c == "deactivate");
    assert!(deactivated.is_some_and(|i| i < dev.calls().len() - 2));
    src.set_gain(Some(21.0)).await.unwrap();
    assert_eq!(dev.calls().last().unwrap(), "set_gain(21)");
}

/// A faulted reader that stays inside its device call past `retune_timeout`:
/// the gain is refused and nothing touches the device.
#[tokio::test]
async fn gain_waiting_on_a_stuck_reader_is_refused() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(400)));
    let src = slow_source(&dev, 100);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    next_block(&mut rx).await;
    dev.delay_next("set_frequency", 600);
    src.tune(tuning(101_000_000, 12_500)).await.unwrap_err();
    let e = src.set_gain(Some(20.0)).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Io(m) if m == "soapy set_gain: the reader thread has not stopped"),
        "{e}"
    );
    assert!(!dev.calls().iter().any(|c| c.starts_with("set_gain")));
    assert_deactivated(&dev).await;
    assert_eq!(dev.overlaps(), 0);
}

/// A reader that does not ack within `retune_timeout` (stuck in a slow read):
/// the caller gets `Io` and the reader drops the command instead of applying a
/// gain the node never persisted.
#[tokio::test]
async fn an_unacked_gain_is_not_applied_later() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(samples(1)));
    let src = slow_source(&dev, 100);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    next_block(&mut rx).await;
    dev.push_reads(vec![MockRead::Slow(16_384, 400)]);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let e = src.set_gain(Some(30.0)).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Io(m) if m == "soapy set_gain timed out"),
        "{e}"
    );
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(src.fault().is_none(), "{:?}", src.fault());
    assert!(
        !dev.calls().iter().any(|c| c.starts_with("set_gain")),
        "{:?}",
        dev.calls()
    );
    assert_eq!(src.gain().unwrap().db, Some(0.0));
}

/// `gain=` in the device args is applied at open by the same call as the op's,
/// and that call's refusals carry the op's texts.
#[tokio::test]
async fn the_gain_arg_at_open_uses_the_same_path() {
    let (args, gain) = zeta_source_soapy::split_zeta_args("driver=hackrf,gain=40").unwrap();
    let gain = gain.gain;
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = SoapySource::with_device_args(SourceId("sdr0".into()), dev.clone(), &args).unwrap();
    let opened = src.gain().unwrap();
    assert_eq!(
        (opened.min_db, opened.max_db, opened.automatic_available),
        (0.0, 76.0, true)
    );
    let g = src.set_gain_now(gain).unwrap();
    assert_eq!(dev.calls(), ["set_gain_mode(false)", "set_gain(40)"]);
    assert_eq!(g.db, Some(40.0));
    // The port's call takes the same path while nothing streams.
    src.set_gain(Some(41.0)).await.unwrap();
    assert_eq!(dev.calls()[2..], ["set_gain_mode(false)", "set_gain(41)"]);
    let e = src.set_gain(Some(90.0)).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Unsupported(m) if m == "gain_db 90 out of range 0..=76 dB for source sdr0"),
        "{e}"
    );
    assert_eq!(dev.calls().len(), 4, "a refused gain touches nothing");

    let dev = Arc::new(MockDevice::hackrf_like().with_gain_mode(false));
    let src = source(&dev);
    assert!(!src.gain().unwrap().automatic_available);
    let e = src.set_gain(None).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Unsupported(m) if m == "source sdr0 has no automatic gain"),
        "{e}"
    );
    src.set_gain(Some(10.0)).await.unwrap();
    assert_eq!(dev.calls(), ["set_gain(10)"]);
}

// The settled-samples contract (`Port::tune`): after a tune, the first block
// at the new centre holds only samples taken after the tune settled.

/// The settle these tests give both the mock's tune and the source.
const SETTLE: Duration = Duration::from_millis(5);

/// A device streaming in real time at the rate set, whose tunes leave 20 000
/// samples of backlog and 5 ms of unsettled samples, behind a source that
/// settles for 5 ms.
fn garbage_source() -> (Arc<MockDevice>, Arc<SoapySource>) {
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_paced_reads()
            .with_tune_garbage(20_000, SETTLE),
    );
    (dev.clone(), settling_source(&dev))
}

/// A device behind a source that settles for 5 ms.
fn settling_source(dev: &Arc<MockDevice>) -> Arc<SoapySource> {
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev.clone())
        .unwrap()
        .with_settle(SETTLE);
    Arc::new(src)
}

fn has_garbage(b: &IqBlock) -> bool {
    b.samples.iter().any(|s| s.re == STALE || s.re == UNSETTLED)
}

/// The next block at `center` within `within`, checking on the way that no
/// block's `t0` goes back past the end of the one before (`last`).
async fn next_at(rx: &mut IqReceiver, center: u64, within: Duration, last: &mut u64) -> IqBlock {
    tokio::time::timeout(within, async {
        loop {
            let b = next_block(rx).await;
            assert!(b.t0.0 >= *last, "t0 {} went back past {}", b.t0.0, *last);
            *last = end_ns(&b);
            if b.center_hz == Hz(center) {
                return b;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("a block at {center} Hz within {within:?}"))
}

/// Tune A, take a block, tune B (its `set_frequency` held `slow_ms` more),
/// and check the blocks at B: the first within `within`, and it and the four
/// after it free of backlog and unsettled samples.
async fn the_blocks_after_a_tune_are_settled(
    dev: &MockDevice,
    src: &SoapySource,
    within: Duration,
    slow_ms: u64,
) {
    let mut rx = src.subscribe();
    let mut last = 0;
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    let a = next_at(&mut rx, 100_000_000, Duration::from_secs(2), &mut last).await;
    assert!(!has_garbage(&a), "the first block at A");
    if slow_ms > 0 {
        dev.delay_next("set_frequency", slow_ms);
    }
    src.tune(tuning(101_000_000, 12_500)).await.unwrap();
    let b = next_at(&mut rx, 101_000_000, within, &mut last).await;
    assert!(!has_garbage(&b), "the first block at B");
    for _ in 0..4 {
        let b = next_at(&mut rx, 101_000_000, Duration::from_secs(1), &mut last).await;
        assert!(!has_garbage(&b), "a later block at B");
    }
}

#[tokio::test]
async fn the_first_block_of_a_new_centre_has_no_backlog_and_no_unsettled_sample() {
    let (dev, src) = garbage_source();
    the_blocks_after_a_tune_are_settled(&dev, &src, Duration::from_secs(2), 0).await;
}

#[tokio::test]
async fn a_slow_set_frequency_still_ends_its_window() {
    let (dev, src) = garbage_source();
    the_blocks_after_a_tune_are_settled(&dev, &src, Duration::from_secs(3), 100).await;
}

/// A scripted sample's index in the stream (its `re`).
fn index(b: &IqBlock) -> f32 {
    b.samples[0].re
}

#[tokio::test]
async fn a_backlog_that_never_drains_ends_at_the_cap() {
    // Scripted reads return at once: no read ever waits for its samples.
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(vec![MockRead::Samples(1024); 8]));
    let src = settling_source(&dev);
    let mut rx = src.subscribe();
    let mut last = 0;
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    let mut a = next_at(&mut rx, 100_000_000, Duration::from_secs(2), &mut last).await;
    while let Ok(Ok(b)) = tokio::time::timeout(Duration::from_millis(50), rx.recv()).await {
        a = b;
    }
    last = end_ns(&a);
    src.tune(tuning(101_000_000, 12_500)).await.unwrap();
    // The cap ends the window only once the settle has passed, and these reads
    // run faster than any clock: let it pass before they come.
    tokio::time::sleep(SETTLE * 2).await;
    dev.push_reads(vec![MockRead::Samples(1024); 40]);
    let b = next_at(&mut rx, 101_000_000, Duration::from_secs(2), &mut last).await;
    // Dropped: at least the settle (5000 samples at 1 Msps), and at most the
    // cap (the call's time and the settle, plus one read) with room to spare.
    let dropped = index(&b) - (index(&a) + a.samples.len() as f32);
    assert!((5000.0..20_000.0).contains(&dropped), "dropped {dropped}");
}

#[tokio::test]
async fn an_overflow_inside_the_tune_window_is_a_tune_gap() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(vec![MockRead::Samples(1024); 8]));
    let src = settling_source(&dev);
    let mut rx = src.subscribe();
    let mut last = 0;
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    next_at(&mut rx, 100_000_000, Duration::from_secs(2), &mut last).await;
    src.tune(tuning(101_000_000, 12_500)).await.unwrap();
    // As in `a_backlog_that_never_drains_ends_at_the_cap`, the settle passes
    // before the reads come.
    tokio::time::sleep(SETTLE * 2).await;
    let mut reads = vec![MockRead::Overflow];
    reads.extend(vec![MockRead::Samples(1024); 40]);
    dev.push_reads(reads);
    next_at(&mut rx, 101_000_000, Duration::from_secs(2), &mut last).await;
    let stats = src.stats().unwrap();
    assert_eq!((stats.tune_gaps, stats.overflows), (1, 0), "{stats:?}");
}

#[tokio::test]
async fn an_overflow_after_the_window_is_an_overflow() {
    let dev = Arc::new(MockDevice::hackrf_like().with_reads(vec![MockRead::Samples(1024); 8]));
    let src = settling_source(&dev);
    let mut rx = src.subscribe();
    let mut last = 0;
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    next_at(&mut rx, 100_000_000, Duration::from_secs(2), &mut last).await;
    src.tune(tuning(101_000_000, 12_500)).await.unwrap();
    // As in `a_backlog_that_never_drains_ends_at_the_cap`, the settle passes
    // before the reads come.
    tokio::time::sleep(SETTLE * 2).await;
    // 20 reads of 1024 run well past the cap (about 6000 samples).
    let mut reads = vec![MockRead::Samples(1024); 20];
    reads.push(MockRead::Overflow);
    reads.extend(vec![MockRead::Samples(1024); 10]);
    dev.push_reads(reads);
    next_at(&mut rx, 101_000_000, Duration::from_secs(2), &mut last).await;
    let counted = wait_until(2000, || src.stats().unwrap().overflows == 1).await;
    let stats = src.stats().unwrap();
    assert!(counted, "{stats:?}");
    assert_eq!(stats.tune_gaps, 0, "{stats:?}");
}

#[tokio::test]
async fn a_rate_change_drops_the_settle_and_no_more() {
    let (_dev, src) = garbage_source();
    let mut rx = src.subscribe();
    let mut last = 0;
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    let a = next_at(&mut rx, 100_000_000, Duration::from_secs(2), &mut last).await;
    // A paced sample's `im` is its index in its stream: the open dropped
    // exactly the settle, 5000 samples at 1 Msps.
    assert_eq!(a.samples[0].im, 5000.0);
    let got = src.tune(tuning(101_000_000, 1_500_000)).await.unwrap();
    assert_eq!(got.bandwidth_hz, Hz(1_500_000), "a rate change");
    let b = next_at(&mut rx, 101_000_000, Duration::from_secs(2), &mut last).await;
    assert!(
        !b.samples.iter().any(|s| s.re == UNSETTLED),
        "an unsettled sample"
    );
    assert_eq!(
        b.samples[0].im, 7500.0,
        "the reopened stream dropped 5 ms at 1.5 Msps, no more"
    );
}

#[test]
fn a_device_asserts_0_9_of_its_capture_usable_unless_told() {
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap();
    assert_eq!(src.capabilities().usable_fraction, Claim::Asserted(0.9));
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev)
        .unwrap()
        .with_usable(0.8);
    assert_eq!(src.capabilities().usable_fraction, Claim::Asserted(0.8));
}

// The sample depths on the device's link.

/// A device naming two link formats, its 16-bit depth measured at
/// `cap_16` and its 8-bit one at 20 MHz, running at its 16 bits.
fn two_depths(cap_16: u64) -> (Arc<MockDevice>, Arc<SoapySource>) {
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_wire_formats(&["sc16", "sc8"])
            .with_paced_reads(),
    );
    let mut src = at_once(SoapySource::with_device(SourceId("sdr0".into()), dev.clone()).unwrap());
    src.set_depths(
        vec![
            Depth {
                bits: 16,
                lossless: true,
                max_bandwidth_hz: Claim::Measured(Hz(cap_16)),
            },
            Depth {
                bits: 8,
                lossless: false,
                max_bandwidth_hz: Claim::Measured(Hz(20_000_000)),
            },
        ],
        16,
    );
    (dev, Arc::new(src))
}

/// The `open_rx` calls so far.
fn opens(dev: &MockDevice) -> Vec<String> {
    dev.calls()
        .into_iter()
        .filter(|c| c.starts_with("open_rx"))
        .collect()
}

#[tokio::test]
async fn set_depth_reopens_the_stream_with_the_depths_argument() {
    let (dev, src) = two_depths(10_000_000);
    let _rx = src.subscribe();
    assert_eq!(src.depth().map(|d| d.bits), Some(16));
    src.tune(tuning(100_000_000, 2_000_000)).await.unwrap();
    assert_eq!(opens(&dev), ["open_rx(Cs8, WIRE=sc16)"]);
    let d = src.set_depth(8).await.unwrap();
    assert_eq!(
        d,
        Depth {
            bits: 8,
            lossless: false,
            max_bandwidth_hz: Claim::Measured(Hz(20_000_000)),
        }
    );
    // Closed, nothing tuned: the caller tunes next.
    assert_eq!(src.current(), None);
    assert_deactivated(&dev).await;
    assert_eq!(src.depth(), Some(d));
    src.tune(tuning(100_000_000, 2_000_000)).await.unwrap();
    assert_eq!(
        opens(&dev),
        ["open_rx(Cs8, WIRE=sc16)", "open_rx(Cs8, WIRE=sc8)"]
    );
    assert_eq!(src.depth().map(|d| d.bits), Some(8));
    // The record keeps the source's own depth's figure.
    assert_eq!(
        src.capabilities().max_bandwidth_hz,
        Claim::Measured(Hz(10_000_000))
    );
}

#[tokio::test]
async fn set_depth_of_an_unlisted_depth_is_unsupported_naming_them() {
    let (_dev, src) = two_depths(10_000_000);
    match src.set_depth(12).await {
        Err(PortError::Unsupported(m)) => assert!(m.contains("16, 8"), "{m}"),
        r => panic!("expected unsupported, got {r:?}"),
    }
    assert_eq!(src.depth().map(|d| d.bits), Some(16));
    // A device with one depth has none to change to.
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = source(&dev);
    assert_eq!(src.depth(), None);
    assert_eq!(
        src.set_depth(8).await,
        Err(PortError::Unsupported("source has one sample depth".into()))
    );
}

#[tokio::test]
async fn a_tune_is_bounded_by_the_depth_in_force() {
    let (_dev, src) = two_depths(10_000_000);
    let _rx = src.subscribe();
    match src.tune(tuning(100_000_000, 15_000_000)).await {
        Err(PortError::OutOfRange {
            field: "bandwidth_hz",
            max: 10_000_000,
            ..
        }) => {}
        r => panic!("expected out of range at 10 MHz, got {r:?}"),
    }
    src.set_depth(8).await.unwrap();
    let got = src.tune(tuning(100_000_000, 15_000_000)).await.unwrap();
    assert_eq!(got.bandwidth_hz, Hz(15_000_000));
}

#[test]
fn a_source_reports_its_devices_serial() {
    let dev = Arc::new(MockDevice::hackrf_like().with_serial("ABC"));
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev).unwrap();
    assert_eq!(src.serial().as_deref(), Some("ABC"));
    // A driver that names no serial gives none.
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev).unwrap();
    assert_eq!(src.serial(), None);
}

#[test]
fn a_source_reports_the_attachment_set_on_it() {
    let dev = Arc::new(MockDevice::hackrf_like().with_serial("ABC"));
    let mut src = SoapySource::with_device(SourceId("sdr0".into()), dev).unwrap();
    assert_eq!(Port::attachment(&src), None);
    src.set_attachment(Some("usb:2-1.4@5000".into()));
    assert_eq!(Port::attachment(&src).as_deref(), Some("usb:2-1.4@5000"));
}

// The raw path of a device whose native format is 16-bit: its samples as the
// device gives them, for the worker's `sc16` ring, beside `Port::subscribe`.

/// A 16-bit device streaming in real time whose tunes leave garbage behind,
/// as [`garbage_source`]'s does, behind a source that settles for 5 ms.
fn sc16_garbage_source() -> (Arc<MockDevice>, Arc<SoapySource>) {
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_native(WireFormat::Cs16)
            .with_paced_reads()
            .with_tune_garbage(20_000, SETTLE),
    );
    (dev.clone(), settling_source(&dev))
}

fn raw_garbage(b: &Sc16Block) -> bool {
    b.samples
        .iter()
        .any(|s| s.re == STALE_SC16 || s.re == UNSETTLED_SC16)
}

fn raw_end_ns(b: &Sc16Block) -> u64 {
    b.t0.0 + b.samples.len() as u64 * 1_000_000_000 / b.sample_rate_hz.0
}

/// As [`next_at`], on the raw path.
async fn next_raw_at(
    rx: &mut Sc16Receiver,
    center: u64,
    within: Duration,
    last: &mut u64,
) -> Sc16Block {
    tokio::time::timeout(within, async {
        loop {
            let b = match rx.recv().await {
                Ok(b) => b,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => panic!("the raw stream closed"),
            };
            assert!(b.t0.0 >= *last, "t0 {} went back past {}", b.t0.0, *last);
            *last = raw_end_ns(&b);
            if b.center_hz == Hz(center) {
                return b;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("a raw block at {center} Hz within {within:?}"))
}

#[tokio::test]
async fn a_cs16_device_hands_raw_blocks_only_after_the_tune_window() {
    let (_dev, src) = sc16_garbage_source();
    // The raw receiver alone keeps the reader running: nothing takes `cf32`.
    let mut raw = src.raw_sc16().expect("a 16-bit device has a raw path");
    let mut last = 0;
    src.tune(tuning(100_000_000, 12_500)).await.unwrap();
    let a = next_raw_at(&mut raw, 100_000_000, Duration::from_secs(2), &mut last).await;
    assert!(!raw_garbage(&a), "the first raw block at A");
    src.tune(tuning(101_000_000, 12_500)).await.unwrap();
    let b = next_raw_at(&mut raw, 101_000_000, Duration::from_secs(2), &mut last).await;
    assert!(!raw_garbage(&b), "the first raw block at B");
    for _ in 0..4 {
        let b = next_raw_at(&mut raw, 101_000_000, Duration::from_secs(1), &mut last).await;
        assert!(!raw_garbage(&b), "a later raw block at B");
    }
}

#[tokio::test]
async fn raw_and_converted_blocks_carry_the_same_samples() {
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_native(WireFormat::Cs16)
            .with_reads(samples(8)),
    );
    let src = source(&dev);
    let mut raw = src.raw_sc16().expect("a 16-bit device has a raw path");
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    for _ in 0..3 {
        let r = tokio::time::timeout(Duration::from_secs(3), raw.recv())
            .await
            .expect("a raw block within 3 s")
            .unwrap();
        let c = next_block(&mut rx).await;
        assert_eq!(
            (r.t0, r.sample_rate_hz, r.center_hz),
            (c.t0, c.sample_rate_hz, c.center_hz)
        );
        let mut want = vec![Complex::new(0.0f32, 0.0); r.samples.len()];
        sc16_to_cf32(&r.samples, &mut want);
        let bits = |x: &[Complex<f32>]| -> Vec<(u32, u32)> {
            x.iter().map(|s| (s.re.to_bits(), s.im.to_bits())).collect()
        };
        assert_eq!(bits(&c.samples), bits(&want));
        // The mock's scripted samples, `v - jv` for a running count `v`.
        assert!(
            r.samples.iter().all(|s| s.im == -s.re),
            "{:?}",
            &r.samples[..4]
        );
    }
    // Without a raw receiver the reader reads `cf32` again, the same samples.
    drop(raw);
    let c = next_block(&mut rx).await;
    assert!(c.samples.iter().all(|s| s.im == -s.re && s.re < 1.0));
}

#[tokio::test]
async fn the_reader_runs_while_either_side_has_a_receiver() {
    let dev = Arc::new(
        MockDevice::hackrf_like()
            .with_native(WireFormat::Cs16)
            .with_reads(samples(64)),
    );
    let src = source(&dev);
    let raw = src.raw_sc16().unwrap();
    let rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    drop(rx);
    // Still read for the raw side.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !dev.calls().contains(&"deactivate".to_string()),
        "{:?}",
        dev.calls()
    );
    drop(raw);
    assert_deactivated(&dev).await;
}

// The receive input: a channel and an antenna port on it, switched by the
// reader between reads.

fn input(channel: u16, antenna: &str) -> Input {
    Input {
        channel,
        antenna: antenna.into(),
    }
}

/// Two channels with two antenna ports each, as SoapyUHD lists a B210's,
/// streaming in real time. The mock starts on channel 0's last port, `RX2`.
fn two_channel_mock() -> MockDevice {
    MockDevice::hackrf_like()
        .with_inputs(vec![vec!["TX/RX", "RX2"], vec!["TX/RX", "RX2"]])
        .with_paced_reads()
}

/// A source on [`two_channel_mock`], tuned, with a block received, and the
/// receiver that keeps its reader running.
async fn two_channel_source(dev: MockDevice) -> (Arc<MockDevice>, Arc<SoapySource>, IqReceiver) {
    let dev = Arc::new(dev);
    let src = source(&dev);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    (dev, src, rx)
}

/// A block sent after now: a receiver taken now sees none sent before.
async fn a_new_block(src: &SoapySource) -> IqBlock {
    next_block(&mut src.subscribe()).await
}

/// Whether `want` appears in `calls` in its order, other calls between.
fn in_order(calls: &[String], want: &[&str]) -> bool {
    let mut at = calls.iter();
    want.iter().all(|w| at.any(|c| c == w))
}

#[tokio::test]
async fn the_options_are_every_channel_and_antenna() {
    let (_dev, src, _rx) = two_channel_source(two_channel_mock()).await;
    let info = src.input().unwrap();
    assert_eq!(
        info.options,
        [
            input(0, "TX/RX"),
            input(0, "RX2"),
            input(1, "TX/RX"),
            input(1, "RX2")
        ]
    );
    assert_eq!(info.current, input(0, "RX2"));
}

#[tokio::test]
async fn an_antenna_on_the_same_channel_does_not_reopen() {
    let (dev, src, _rx) = two_channel_source(two_channel_mock()).await;
    let restarts = src.stats().unwrap().restarts;
    let from = dev.calls().len();
    let info = src.set_input(input(0, "TX/RX")).await.unwrap();
    assert_eq!(src.stats().unwrap().restarts, restarts);
    assert_eq!(info.current, input(0, "TX/RX"));
    assert_eq!(src.input().unwrap().current, input(0, "TX/RX"));
    let since = &dev.calls()[from..];
    assert!(
        since.contains(&"select_input(0,TX/RX)".to_string()),
        "{since:?}"
    );
    assert!(!since.iter().any(|c| c.starts_with("open_rx")), "{since:?}");
    let on: Vec<(String, String)> = dev
        .call_threads()
        .into_iter()
        .filter(|(c, _)| c.starts_with("select_input"))
        .collect();
    assert_eq!(on, [("select_input(0,TX/RX)".into(), "soapy-sdr0".into())]);
    a_new_block(&src).await;
}

#[tokio::test]
async fn another_channel_reopens_in_order() {
    let (dev, src, _rx) = two_channel_source(two_channel_mock()).await;
    let before = src.current();
    let restarts = src.stats().unwrap().restarts;
    let from = dev.calls().len();
    let info = src.set_input(input(1, "RX2")).await.unwrap();
    assert_eq!(info.current, input(1, "RX2"));
    let since = dev.calls()[from..].to_vec();
    assert!(
        in_order(
            &since,
            &[
                "drop",
                "select_input(1,RX2)",
                "set_sample_rate(1000000)",
                "set_frequency(100000000)",
                "set_gain(0)",
                "open_rx(Cs8)",
                "activate"
            ]
        ),
        "{since:?}"
    );
    assert!(!since.contains(&"select_input_while_open".to_string()));
    let b = a_new_block(&src).await;
    assert_eq!(b.center_hz, Hz(100_000_000));
    assert_eq!(src.stats().unwrap().restarts, restarts + 1);
    assert_eq!(src.current(), before);
    assert_eq!(src.input().unwrap().current, input(1, "RX2"));
    assert!(src.fault().is_none());
}

/// A channel switch slower than the retune bound (the device's select taking
/// 300 ms against a 200 ms bound, scaled down as the gain's timeout tests
/// scale it) still gets its answer: an input change has its own, longer bound.
#[tokio::test]
async fn a_slow_switch_outlasting_the_retune_bound_still_answers() {
    let dev = Arc::new(two_channel_mock());
    let src = slow_source(&dev, 200);
    let mut rx = src.subscribe();
    src.tune(tuning(100_000_000, 1_000_000)).await.unwrap();
    next_block(&mut rx).await;
    dev.delay_next("select_input", 300);
    let info = src.set_input(input(1, "RX2")).await.unwrap();
    assert_eq!(info.current, input(1, "RX2"));
    assert_eq!(src.input().unwrap().current, input(1, "RX2"));
    assert!(src.fault().is_none(), "{:?}", src.fault());
    a_new_block(&src).await;
}

#[tokio::test]
async fn a_failed_switch_goes_back() {
    let (dev, src, _rx) = two_channel_source(two_channel_mock()).await;
    let from = dev.calls().len();
    dev.fail_next("select_input", "no such port");
    let e = src.set_input(input(1, "RX2")).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Io(m) if m == "soapy select_input(1,RX2): no such port"),
        "{e}"
    );
    assert_eq!(src.input().unwrap().current, input(0, "RX2"));
    let since = dev.calls()[from..].to_vec();
    assert!(
        in_order(
            &since,
            &[
                "select_input(1,RX2)",
                "select_input(0,RX2)",
                "set_sample_rate(1000000)",
                "set_frequency(100000000)",
                "open_rx(Cs8)",
                "activate"
            ]
        ),
        "{since:?}"
    );
    assert!(src.fault().is_none(), "{:?}", src.fault());
    a_new_block(&src).await;
}

/// The way back fails too: the device is lost, as when a reopen fails, and the
/// closed stream is not touched again.
#[tokio::test]
async fn a_failed_switch_that_cannot_go_back_loses_the_device() {
    let (dev, src, _rx) = two_channel_source(two_channel_mock()).await;
    dev.fail_next("select_input", "no such port");
    dev.fail_next("select_input", "still no port");
    let e = src.set_input(input(1, "RX2")).await.unwrap_err();
    let want = "soapy select_input(1,RX2): no such port; \
                back to ch 0 RX2: soapy select_input(0,RX2): still no port";
    assert!(matches!(&e, PortError::Io(m) if m == want), "{e}");
    assert_ended_at(&dev, "select_input(0,RX2)").await;
    assert!(src.is_lost());
    assert_eq!(src.fault().as_deref(), Some(want));
    assert_eq!(src.input().unwrap().current, input(0, "RX2"));
}

#[tokio::test]
async fn an_input_that_is_no_option_is_refused() {
    let dev = Arc::new(two_channel_mock());
    let src = source(&dev);
    let e = src.set_input(input(2, "RX2")).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Unsupported(m)
            if m == "input ch 2 RX2: not one of ch 0 TX/RX, ch 0 RX2, ch 1 TX/RX, ch 1 RX2"),
        "{e}"
    );
    let e = src.set_input_now(input(0, "LNAW")).unwrap_err();
    assert!(matches!(&e, PortError::Unsupported(_)), "{e}");
    assert!(dev.calls().is_empty(), "{:?}", dev.calls());
}

#[tokio::test]
async fn an_input_with_no_reader_goes_to_the_device() {
    let dev = Arc::new(two_channel_mock());
    let src = source(&dev);
    let info = src.set_input(input(1, "RX2")).await.unwrap();
    assert_eq!(info.current, input(1, "RX2"));
    assert_eq!(src.input().unwrap().current, input(1, "RX2"));
    let on: Vec<(String, String)> = dev
        .call_threads()
        .into_iter()
        .filter(|(c, _)| c.starts_with("select_input"))
        .collect();
    assert_eq!(on.len(), 1, "{on:?}");
    assert_eq!(on[0].0, "select_input(1,RX2)");
    assert_ne!(on[0].1, "soapy-sdr0", "on the caller's thread");
    // The driver's `open` takes the same path.
    let info = src.set_input_now(input(0, "TX/RX")).unwrap();
    assert_eq!(info.current, input(0, "TX/RX"));
    assert!(!dev.calls().contains(&"select_input_while_open".to_string()));
}

#[tokio::test]
async fn an_input_after_a_queued_retune_keeps_both() {
    let (_dev, src, _rx) = two_channel_source(two_channel_mock()).await;
    let (tuned, switched) = tokio::join!(
        src.tune(tuning(101_000_000, 2_000_000)),
        src.set_input(input(1, "RX2"))
    );
    tuned.unwrap();
    switched.unwrap();
    assert_eq!(src.current(), Some(tuning(101_000_000, 2_000_000)));
    assert_eq!(src.input().unwrap().current, input(1, "RX2"));
    let b = a_new_block(&src).await;
    assert_eq!(
        (b.center_hz, b.sample_rate_hz),
        (Hz(101_000_000), Hz(2_000_000))
    );
}

#[tokio::test]
async fn a_gain_the_new_channel_refuses_does_not_undo_the_switch() {
    use zeta_source_soapy::device::SoapyDevice;
    let dev = two_channel_mock().with_gain_range_on(1, 0.0, 30.0);
    let (dev, src, _rx) = two_channel_source(dev).await;
    src.set_gain(Some(60.0)).await.unwrap();
    let from = dev.calls().len();
    let info = src.set_input(input(1, "RX2")).await.unwrap();
    assert_eq!(info.current, input(1, "RX2"));
    let since = dev.calls()[from..].to_vec();
    assert!(
        in_order(
            &since,
            &["select_input(1,RX2)", "set_gain(60)", "open_rx(Cs8)"]
        ),
        "{since:?}"
    );
    let g = src.gain().unwrap();
    assert_eq!(g.db, Some(dev.gain().unwrap()));
    assert_eq!((g.db, g.min_db, g.max_db), (Some(0.0), 0.0, 30.0));
    assert!(src.fault().is_none());
    a_new_block(&src).await;
}

#[tokio::test]
async fn a_device_with_one_input_has_none() {
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = source(&dev);
    assert_eq!(src.input(), None);
    let e = src.set_input(input(0, "TX/RX")).await.unwrap_err();
    assert!(
        matches!(&e, PortError::Unsupported(m) if m == "source has one input"),
        "{e}"
    );
    assert!(dev.calls().is_empty(), "{:?}", dev.calls());
}

#[test]
fn a_cs8_device_has_no_raw_path() {
    // The 8-bit mock (a HackRF's native format), and a device that gives
    // `cf32`: their samples reach the ring converted, as `cf32`.
    let dev = Arc::new(MockDevice::hackrf_like());
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev).unwrap();
    assert!(src.raw_sc16().is_none());
    let dev = Arc::new(MockDevice::hackrf_like().with_native(WireFormat::Cf32));
    let src = SoapySource::with_device(SourceId("sdr0".into()), dev).unwrap();
    assert!(src.raw_sc16().is_none());
}
