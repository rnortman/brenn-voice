//! Steady-state capture accounting, conversion (whole, one channel over a
//! range, back to S16 at a gain that saturates, and S16 at a gain) and level
//! reading
//! allocate nothing: after set-up, a thousand rounds on one thread are counted by a
//! global allocator that counts that thread's allocations.

use audio_input::{
    CaptureAccounting, ChannelLevel, ChannelRole, LevelMeter, LossCause, SampleFormat, StreamSpec,
    f32_to_s16, gain_s16,
};
use counting_alloc::{Counting, allocations};

#[global_allocator]
static GLOBAL: Counting = Counting;

const PERIOD: usize = 320;

#[test]
fn a_thousand_blocks_accounted_converted_and_metered_allocate_nothing() {
    let roles = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    let spec = StreamSpec::new(16000, SampleFormat::S16Le, &roles).unwrap();
    let mut accounting = CaptureAccounting::new(spec, PERIOD as u32, 20).unwrap();
    let mut storage = [ChannelLevel::default(); 6];
    let mut meter = LevelMeter::new(&mut storage, &spec, 16000).unwrap();
    let capture: Vec<u8> = (0..PERIOD * spec.frame_bytes())
        .map(|i| (i % 251) as u8)
        .collect();
    let mut planes = vec![vec![0.0f32; PERIOD]; 6];
    let mut s16 = vec![0i16; PERIOD];
    let mut saturated = 0u64;
    let mut completed = 0;

    let ((), allocated) = allocations(|| {
        for round in 0..1000u32 {
            if round % 100 == 99 {
                accounting.recovered(LossCause::Overrun);
                accounting.timed_out();
            }
            let (block, _) = accounting
                .delivered(&capture, round % 400)
                .unwrap()
                .unwrap();
            let [a, b, c, d, e, f] = &mut planes[..] else {
                unreachable!()
            };
            block
                .to_planar_f32(&mut [
                    &mut a[..],
                    &mut b[..],
                    &mut c[..],
                    &mut d[..],
                    &mut e[..],
                    &mut f[..],
                ])
                .unwrap();
            let (head, tail) = a.split_at_mut(PERIOD / 3);
            block.channel_to_f32(2, PERIOD - head.len(), head).unwrap();
            block.channel_to_f32(5, 0, tail).unwrap();
            saturated += f32_to_s16(&b[..], 40.0, &mut s16).unwrap();
            saturated += gain_s16(&mut s16, 0.5).unwrap();
            saturated += gain_s16(&mut s16, 4.0).unwrap();
            if meter.add(&block).unwrap() {
                completed += 1;
                meter.reset();
            }
        }
    });

    assert_eq!(allocated, 0);
    assert!(saturated > 0);
    assert_eq!(accounting.position(), 1000 * PERIOD as u64);
    assert_eq!(completed, 1000 * PERIOD / 16000);
}
