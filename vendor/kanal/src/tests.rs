use std::{
   sync::atomic::{AtomicBool, AtomicUsize, Ordering},
   thread,
};

use super::*;

/// Counts its drops. `N` pads it past pointer size, so `N == 0` takes the
/// inline `KanalPtr` path and `N > 0` the by-address path.
struct Counted<'a, const N: usize>(&'a AtomicUsize, [usize; N]);

impl<const N: usize> Drop for Counted<'_, N> {
   fn drop(&mut self) {
      self.0.fetch_add(1, Ordering::SeqCst);
   }
}

/// Spins until a sender is parked in the wait list, so the send under test
/// takes the blocking path instead of handing off to a waiting receiver.
fn wait_for_sender<T>(receiver: &Receiver<T>) {
   let deadline = Instant::now() + Duration::from_secs(5);
   while acquire_internal(&receiver.internal).wait_list.is_empty() {
      assert!(Instant::now() < deadline, "sender never queued");
      thread::yield_now();
   }
}

fn blocked_send_transfers_ownership_once<const N: usize>() {
   let drops = AtomicUsize::new(0);
   let (sender, receiver) = bounded(0);
   thread::scope(|scope| {
      let worker = scope.spawn(|| {
         let mut payload = Some(Counted(&drops, [0; N]));
         sender
            .send_option_timeout(&mut payload, Duration::from_secs(10))
            .unwrap();
         assert!(payload.is_none());
      });
      wait_for_sender(&receiver);
      let payload = receiver.recv().unwrap();
      worker.join().unwrap();
      assert_eq!(drops.load(Ordering::SeqCst), 0, "sender dropped sent data");
      drop(payload);
      assert_eq!(drops.load(Ordering::SeqCst), 1);
   });
}

fn failed_send_returns_ownership<const N: usize>() {
   let drops = AtomicUsize::new(0);
   let (sender, receiver) = bounded(0);

   let mut payload = Some(Counted(&drops, [0; N]));
   assert_eq!(
      sender.send_option_timeout(&mut payload, Duration::ZERO),
      Err(SendErrorTimeout::Timeout)
   );
   assert_eq!(drops.load(Ordering::SeqCst), 0);
   drop(payload.expect("timed out send keeps its payload"));
   assert_eq!(drops.load(Ordering::SeqCst), 1);

   thread::scope(|scope| {
      let worker = scope.spawn(|| {
         let mut payload = Some(Counted(&drops, [0; N]));
         assert_eq!(
            sender.send_option_timeout(&mut payload, Duration::from_secs(10)),
            Err(SendErrorTimeout::Closed)
         );
         assert_eq!(drops.load(Ordering::SeqCst), 1);
         drop(payload.expect("closed send keeps its payload"));
      });
      wait_for_sender(&receiver);
      drop(receiver);
      worker.join().unwrap();
   });
   assert_eq!(drops.load(Ordering::SeqCst), 2);
}

#[test]
fn send_option_timeout_blocked_transfer_small() {
   blocked_send_transfers_ownership_once::<0>();
}

#[test]
fn send_option_timeout_blocked_transfer_large() {
   blocked_send_transfers_ownership_once::<4>();
}

#[test]
fn send_option_timeout_failure_small() {
   failed_send_returns_ownership::<0>();
}

#[test]
fn send_option_timeout_failure_large() {
   failed_send_returns_ownership::<4>();
}

/// Length of the idle waits that must park instead of spin.
const IDLE_WAIT: Duration = Duration::from_millis(500);
/// Deadline of the timed side of a handoff race, and half the span of the
/// other side's random arrival delay.
const RACE_WINDOW: Duration = Duration::from_micros(100);
/// Handoffs per race test.
const RACE_SENDS: usize = 2000;

/// CPU time the calling thread has consumed.
#[cfg(unix)]
fn thread_cpu_time() -> Option<Duration> {
   let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
   // Safety: `ts` is a valid out pointer for the call.
   let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
   assert_eq!(rc, 0);
   Some(Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32))
}

/// No per-thread CPU clock without `libc`: idle waits are checked by wall time
/// only.
#[cfg(not(unix))]
fn thread_cpu_time() -> Option<Duration> {
   None
}

/// Asserts an idle timed wait runs its whole duration while the thread is
/// parked: a spinning or yielding wait burns CPU time close to wall time.
fn assert_idle_wait_parks(wait: impl FnOnce()) {
   let cpu_before = thread_cpu_time();
   let start = Instant::now();
   wait();
   let wall = start.elapsed();
   assert!(wall >= IDLE_WAIT, "returned after {wall:?}");
   if let (Some(before), Some(after)) = (cpu_before, thread_cpu_time()) {
      let cpu = after - before;
      assert!(cpu < IDLE_WAIT / 5, "burned {cpu:?} of CPU waiting {wall:?}");
   }
}

#[test]
fn recv_timeout_idle_wait_parks() {
   let (_sender, receiver) = bounded::<usize>(0);
   assert_idle_wait_parks(|| {
      assert_eq!(receiver.recv_timeout(IDLE_WAIT), Err(ReceiveErrorTimeout::Timeout));
   });
}

#[test]
fn send_timeout_idle_wait_parks() {
   let (sender, _receiver) = bounded::<usize>(0);
   assert_idle_wait_parks(|| {
      assert_eq!(sender.send_timeout(1, IDLE_WAIT), Err(SendErrorTimeout::Timeout));
   });
}

/// A timed wait that expires leaves its thread registered for the completing
/// side. When cancelling then fails because the other side already owns the
/// signal, the plain `wait` that follows must still receive the completion.
#[test]
fn wait_after_expired_timed_wait_receives_completion() {
   let mut slot = MaybeUninit::<usize>::uninit();
   let sig = Signal::new_sync(KanalPtr::new_write_address_ptr(slot.as_mut_ptr()));
   assert!(!sig.wait_timeout(Instant::now() + Duration::from_millis(20)));
   let terminator = sig.get_terminator();
   thread::scope(|scope| {
      scope.spawn(move || {
         thread::sleep(Duration::from_millis(50));
         // Safety: the signal is pending and completed once.
         unsafe { terminator.send(7) }
      });
      assert!(sig.wait(), "completion lost after an expired timed wait");
   });
   // Safety: the sender wrote the value into the signal.
   assert_eq!(unsafe { sig.assume_init() }, 7);
}

/// Xorshift generator for the arrival delay of the untimed side of a race.
struct Jitter(u64);

impl Jitter {
   /// Busy-waits a pseudo-random time below `2 * RACE_WINDOW`, so the
   /// untimed side lands on either side of the other side's deadline.
   fn spin(&mut self) {
      self.0 ^= self.0 << 13;
      self.0 ^= self.0 >> 7;
      self.0 ^= self.0 << 17;
      let delay = Duration::from_nanos(self.0 % (2 * RACE_WINDOW).as_nanos() as u64);
      let until = Instant::now() + delay;
      while Instant::now() < until {
         std::hint::spin_loop();
      }
   }
}

/// Payload whose words all hold the same sequence number: `N == 1` takes the
/// inline `KanalPtr` path, a larger `N` the by-address path, and a torn
/// transfer shows up as differing words.
fn packet<const N: usize>(seq: usize) -> [usize; N] {
   [seq; N]
}

fn unpack<const N: usize>(packet: [usize; N]) -> usize {
   assert!(packet.iter().all(|&word| word == packet[0]), "torn packet {packet:?}");
   packet[0]
}

/// A receiver whose `recv_timeout` deadline keeps expiring while a sender
/// arrives at random times around it. Every blocking send must be received
/// exactly once, and nothing may report closed while the sender lives.
fn recv_timeout_deadline_race<const N: usize>() {
   let (sender, receiver) = bounded::<[usize; N]>(0);
   let sender_done = AtomicBool::new(false);
   let sender_done = &sender_done;
   let received = thread::scope(|scope| {
      scope.spawn(move || {
         let mut jitter = Jitter(0x9e37_79b9_7f4a_7c15);
         for seq in 0..RACE_SENDS {
            jitter.spin();
            sender.send(packet(seq)).expect("receiver is alive");
         }
         sender_done.store(true, Ordering::SeqCst);
         drop(sender);
      });
      let mut received = Vec::new();
      loop {
         match receiver.recv_timeout(RACE_WINDOW) {
            Ok(packet) => received.push(unpack(packet)),
            Err(ReceiveErrorTimeout::Timeout) => {},
            Err(err) => {
               assert!(sender_done.load(Ordering::SeqCst), "{err:?} while the sender lives");
               break received;
            },
         }
      }
   });
   assert_eq!(received, (0..RACE_SENDS).collect::<Vec<_>>());
}

/// A sender whose `send_timeout` deadline keeps expiring while a receiver
/// arrives at random times around it. A send that reported success must be
/// received exactly once, and a timed-out send must not be received.
fn send_timeout_deadline_race<const N: usize>() {
   let (sender, receiver) = bounded::<[usize; N]>(0);
   let sender_done = AtomicBool::new(false);
   let sender_done = &sender_done;
   let producer = thread::scope(|scope| {
      let producer = scope.spawn(move || {
         let mut sent = Vec::new();
         for seq in 0..RACE_SENDS {
            match sender.send_timeout(packet(seq), RACE_WINDOW) {
               Ok(()) => sent.push(seq),
               Err(SendErrorTimeout::Timeout) => {},
               Err(err) => panic!("{err:?} while the receiver lives"),
            }
         }
         sender_done.store(true, Ordering::SeqCst);
         drop(sender);
         sent
      });
      let mut jitter = Jitter(0xd1b5_4a32_d192_ed03);
      let mut received = Vec::new();
      loop {
         jitter.spin();
         match receiver.recv() {
            Ok(packet) => received.push(unpack(packet)),
            Err(err) => {
               assert!(sender_done.load(Ordering::SeqCst), "{err:?} while the sender lives");
               break;
            },
         }
      }
      (producer.join().unwrap(), received)
   });
   assert_eq!(producer.0, producer.1);
}

#[test]
fn recv_timeout_deadline_race_small() {
   recv_timeout_deadline_race::<1>();
}

#[test]
fn recv_timeout_deadline_race_large() {
   recv_timeout_deadline_race::<4>();
}

#[test]
fn send_timeout_deadline_race_small() {
   send_timeout_deadline_race::<1>();
}

#[test]
fn send_timeout_deadline_race_large() {
   send_timeout_deadline_race::<4>();
}
