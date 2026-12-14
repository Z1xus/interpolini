use std::path::Path;

use rayon::prelude::*;

use crate::Result;
use crate::budget;
use crate::decode::{Decoder, Meta};
use crate::work::{Cancel, Follow};

const STEP: usize = 4;
const SPOTS: i32 = 3;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn sad_avx2(first: &[u8], second: &[u8]) -> u64 {
    use std::arch::x86_64::{
        _mm256_add_epi64, _mm256_extract_epi64, _mm256_loadu_si256, _mm256_sad_epu8,
        _mm256_setzero_si256,
    };
    let len = first.len().min(second.len());
    let mut acc = _mm256_setzero_si256();
    let mut i = 0;
    while i + 32 <= len {
        unsafe {
            let va = _mm256_loadu_si256(first.as_ptr().add(i).cast());
            let vb = _mm256_loadu_si256(second.as_ptr().add(i).cast());
            acc = _mm256_add_epi64(acc, _mm256_sad_epu8(va, vb));
        }
        i += 32;
    }
    let mut sum = (_mm256_extract_epi64::<0>(acc) as u64)
        + (_mm256_extract_epi64::<1>(acc) as u64)
        + (_mm256_extract_epi64::<2>(acc) as u64)
        + (_mm256_extract_epi64::<3>(acc) as u64);
    for (&a, &b) in first[i..len].iter().zip(&second[i..len]) {
        sum += u64::from(a.abs_diff(b));
    }
    sum
}

#[cfg(target_arch = "aarch64")]
fn sad_neon(first: &[u8], second: &[u8]) -> u64 {
    use std::arch::aarch64::{
        vabdq_u8, vaddlvq_u32, vdupq_n_u32, vld1q_u8, vpadalq_u16, vpaddlq_u8,
    };
    let len = first.len().min(second.len());
    let mut acc = unsafe { vdupq_n_u32(0) };
    let mut i = 0;
    while i + 16 <= len {
        unsafe {
            let va = vld1q_u8(first.as_ptr().add(i));
            let vb = vld1q_u8(second.as_ptr().add(i));
            acc = vpadalq_u16(acc, vpaddlq_u8(vabdq_u8(va, vb)));
        }
        i += 16;
    }
    let mut sum = unsafe { vaddlvq_u32(acc) };
    for (&a, &b) in first[i..len].iter().zip(&second[i..len]) {
        sum += u64::from(a.abs_diff(b));
    }
    sum
}

fn distance(first: &[u8], second: &[u8]) -> u64 {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        return unsafe { sad_avx2(first, second) };
    }
    #[cfg(target_arch = "aarch64")]
    {
        return sad_neon(first, second);
    }
    #[allow(unreachable_code)]
    first
        .iter()
        .zip(second)
        .map(|(&a, &b)| u64::from(a.abs_diff(b)))
        .sum()
}

pub fn differences(clip: &Path, from: f64, to: f64, cancel: &Cancel) -> Result<Vec<Vec<f32>>> {
    const SAMPLE: i32 = 100;
    let mut range = 0..0;
    let mut split = None;
    let mut probe = Decoder::chosen(clip, |fps, height, frames| {
        range = (from * fps) as i32..((to * fps) as i32).min(frames);
        let cores = budget::own().min(budget::useful(height));
        let span = range.end.saturating_sub(range.start);
        if span / SPOTS - SAMPLE >= crate::decode::NEAR && cores >= SPOTS as usize {
            let share = cores / SPOTS as usize;
            split = Some(share);
            cores - share * (SPOTS as usize - 1)
        } else {
            cores
        }
    })?
    .following(&Follow::new(cancel));
    let Meta { width, height, .. } = probe.meta();
    let (width, height) = (width as usize, height as usize);
    let rows = height.div_ceil(STEP);
    let bytes = width * rows;
    let denom = bytes.max(1) as f32;
    let (start, end) = (range.start, range.end);
    let span = end.saturating_sub(start);
    if span <= 1 {
        return Ok(vec![Vec::new()]);
    }
    let sample = |decoder: &mut Decoder, range: std::ops::Range<i32>| -> Result<Vec<f32>> {
        let mut pictures = [vec![0u8; bytes], vec![0u8; bytes]];
        let mut row = Vec::with_capacity(range.len().saturating_sub(1));
        for (step, n) in range.enumerate() {
            cancel.check()?;
            decoder.luma_sampled(n, STEP, &mut pictures[step % 2])?;
            if step > 0 {
                row.push(distance(&pictures[0], &pictures[1]) as f32 / denom);
            }
        }
        Ok(row)
    };
    if span <= SAMPLE * SPOTS {
        return Ok(vec![sample(&mut probe, start..end)?]);
    }
    let third = span / SPOTS;
    let ranges = (0..SPOTS).map(|spot| {
        let left = start + spot * third;
        let right = if spot + 1 == SPOTS { end } else { left + third };
        let first = left + (right - left - SAMPLE) / 2;
        first..first + SAMPLE
    });
    let Some(threads) = split else {
        return ranges.map(|range| sample(&mut probe, range)).collect();
    };
    let mut probe = Some(probe);
    let tasks: Vec<_> = ranges.map(|range| (range, probe.take())).collect();
    budget::install(|| {
        tasks
            .into_par_iter()
            .map(|(range, reused)| {
                let mut decoder = match reused {
                    Some(decoder) => decoder,
                    None => Decoder::threaded(clip, threads)?.following(&Follow::new(cancel)),
                };
                sample(&mut decoder, range)
            })
            .collect()
    })
}

fn gap(differences: &[Vec<f32>]) -> f32 {
    const SHIFT: f32 = 0.01;
    const REPEAT: f32 = 0.1;
    let mut logs: Vec<f32> = differences
        .iter()
        .flatten()
        .map(|d| (d + SHIFT).ln())
        .collect();
    logs.sort_by(f32::total_cmp);
    let (count, total) = (logs.len() as f32, logs.iter().sum::<f32>());
    let (mut below, mut best) = (0.0, (0.0, 0.0, 0.0));
    for i in 1..logs.len() {
        below += logs[i - 1];
        let (low, high) = (below / i as f32, (total - below) / (count - i as f32));
        let share = i as f32 / count;
        let spread = share * (1.0 - share) * (low - high).powi(2);
        if spread > best.0 {
            best = (spread, (logs[i - 1] + logs[i]) / 2.0, low);
        }
    }
    match best.2.exp() - SHIFT < REPEAT {
        true => best.1.exp() - SHIFT,
        false => 0.0,
    }
}

pub fn repeats(differences: &[Vec<f32>]) -> f32 {
    let gap = gap(differences);
    let all = differences.iter().flatten();
    let below = all.clone().filter(|difference| **difference < gap).count();
    below as f32 / all.count().max(1) as f32
}

pub fn threshold(differences: &[Vec<f32>], share: f32) -> f32 {
    let gap = gap(differences);
    let all = differences.iter().flatten().copied();
    let mut repeats: Vec<f32> = all.filter(|difference| *difference < gap).collect();
    repeats.sort_by(f32::total_cmp);
    match (share * repeats.len() as f32).round() as usize {
        0 => 0.0,
        count if count >= repeats.len() => gap,
        count => repeats[count - 1].next_up(),
    }
}
