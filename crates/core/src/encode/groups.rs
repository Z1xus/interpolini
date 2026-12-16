use std::collections::VecDeque;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

use ffmpeg_next::{Packet, format, frame};

use super::{Effort, Encoder, GOP, Output, Packer, budget, config, context, engines, head};
use crate::{Result, work};

type Job = JoinHandle<Result<(Packer, Vec<Packet>)>>;

pub(crate) struct Groups {
    idle: Vec<Packer>,
    pending: VecDeque<Job>,
    input: Option<SyncSender<frame::Video>>,
    span: i32,
}

impl Encoder {
    pub(crate) fn distribute(&mut self, config: &Output, frames: i32) -> Option<Groups> {
        if !self.name.ends_with("_nvenc")
            || frames < GOP as i32
            || !matches!(config.effort, Effort::Fast | Effort::Fastest)
            || self.convert.is_some()
            || self.spare.is_some()
            || config.target != config::Target::Quality
            || !config.options.trim().is_empty()
            || !self
                .output
                .format()
                .flags()
                .contains(format::Flags::GLOBAL_HEADER)
        {
            return None;
        }
        let same = if self.name == "h264_nvenc" {
            engines()
        } else {
            1
        };
        if same <= 1 {
            return None;
        }
        let main = self.encoder.as_ref()?;
        let header = head(main);
        if header.is_empty() {
            return None;
        }
        let luma = (self.meta.width as usize).next_multiple_of(64) * self.meta.height as usize;
        let bytes = if self.yuv444 {
            luma * 3
        } else {
            luma + luma / 2
        };
        let bytes = bytes * if self.depth > 8 { 2 } else { 1 };
        let room = budget::bytes(budget::current()) / 4 / bytes.max(1);
        let frames = frames as usize;
        let limit = (room / 48).min(frames / 96);
        let mut idle = Vec::new();
        for _ in 1..same {
            if idle.len() + 1 >= limit {
                break;
            }
            if let Some(Ok(video)) =
                context(&self.name, &self.meta, self.base, config, None, true, false)
                && video.format() == main.format()
                && unsafe { (*video.as_ptr()).has_b_frames == (*main.as_ptr()).has_b_frames }
                && head(&video) == header
            {
                idle.push(Packer(video));
            }
        }
        if idle.is_empty() {
            return None;
        }
        idle.push(Packer(self.encoder.take()?));
        let capacity = (room / idle.len()).min(GOP as usize);
        let groups = frames.div_ceil(capacity).max(idle.len());
        let span = frames.div_ceil(groups);
        Some(Groups {
            idle,
            pending: VecDeque::new(),
            input: None,
            span: span as i32,
        })
    }
}

impl Groups {
    pub(crate) fn count(&self) -> usize {
        self.idle.len() + self.pending.len()
    }

    fn collect(&mut self, mux: &mut Encoder) -> Result<()> {
        let job = self.pending.pop_front().ok_or("no encoder")?;
        let (packer, packets) = job.join().map_err(|_| "the encoder stopped")??;
        self.idle.push(packer);
        mux.pass(packets)
    }

    pub(crate) fn write(&mut self, mux: &mut Encoder, frame: frame::Video, n: i32) -> Result<()> {
        if n % self.span == 0 {
            self.input = None;
            if self.idle.is_empty() {
                self.collect(mux)?;
            }
            let mut packer = self.idle.pop().ok_or("no encoder")?;
            let (send, receive) = sync_channel(self.span as usize);
            self.input = Some(send);
            self.pending.push_back(work::spawn("nvenc", move || {
                let mut packets = Vec::new();
                let mut frames = 0;
                for (offset, frame) in receive.into_iter().enumerate() {
                    packer.pack(frame, n + offset as i32, offset == 0, false, &mut packets)?;
                    frames += 1;
                }
                packer.end(&mut packets)?;
                if packets.len() != frames || !packets.first().is_some_and(Packet::is_key) {
                    return Err("invalid NVENC frame group".into());
                }
                Ok((packer, packets))
            }));
        }
        if self
            .input
            .as_ref()
            .ok_or("no encoder")?
            .send(frame)
            .is_err()
        {
            self.finish(mux)?;
            return Err("the encoder stopped".into());
        }
        Ok(())
    }

    pub(crate) fn finish(&mut self, mux: &mut Encoder) -> Result<()> {
        self.input = None;
        while !self.pending.is_empty() {
            self.collect(mux)?;
        }
        Ok(())
    }
}

impl Drop for Groups {
    fn drop(&mut self) {
        self.input = None;
        for job in self.pending.drain(..) {
            let _ = job.join();
        }
    }
}
