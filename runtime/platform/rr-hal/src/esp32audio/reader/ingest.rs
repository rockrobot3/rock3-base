// SPDX-License-Identifier: Apache-2.0
//! 会话内帧落账（批893 自 `reader.rs` 按职责拆出）：拆帧器弹出 → 分类 → 入环/
//! 记账（首帧就绪/首次溢丢/首条回执各打一行），以及帧界损坏与 CRC 未过门的
//! 计数文案。会话主循环/心跳节拍仍在父模块。

use super::*;
/// 会话内「只打一次」观测旗标（跨重连保留：首帧就绪/首次溢丢/首条回执各打一行）。
#[derive(Default)]
pub(super) struct Rr3IngestLog {
    ready: bool,
    overflow: bool,
    ack: bool,
}

/// 会话内帧落账：把拆帧器已喂入的字节逐帧弹出 → 分类 → 入环/记账。
/// 断流与读失败留在读循环（连接级），本函数只处理"已到手的完整帧"；
/// `err_streak/err_total` 是会话内计数（重连即新流），调用方持有。
pub(super) fn rr3_esp32_frames(
    core: &Rr3Esp32AudioCore,
    asm: &mut FrameAssembler,
    once: &mut Rr3IngestLog,
    err_streak: &mut u64,
    err_total: &mut u64,
) {
    loop {
        match asm.pull() {
            Ok(Some((hdr, body))) => rr3_esp32_frame(core, once, err_streak, err_total, hdr, body),
            Ok(None) => break,
            Err((discarded, why)) => rr3_esp32_lost(core, err_streak, err_total, discarded, &why),
        }
    }
}

/// 一帧的分类落账：好帧入环/记账，坏帧按门故障计数。
fn rr3_esp32_frame(
    core: &Rr3Esp32AudioCore,
    once: &mut Rr3IngestLog,
    err_streak: &mut u64,
    err_total: &mut u64,
    hdr: Rr3Header,
    body: Vec<u8>,
) {
    match rr3_esp32_classify(&hdr, &body) {
        Ok(frame) => rr3_esp32_take(core, once, err_streak, frame),
        Err(e) => rr3_esp32_miss(core, err_streak, err_total, &e),
    }
}

/// 过门好帧的两类落账：音频入环并清连续坏帧计数，回执按成败记账。
fn rr3_esp32_take(
    core: &Rr3Esp32AudioCore,
    once: &mut Rr3IngestLog,
    streak: &mut u64,
    frame: Rr3BoardFrameIn,
) {
    match frame {
        Rr3BoardFrameIn::Audio(chunk) => {
            *streak = 0;
            rr3_esp32_take_audio(core, once, chunk);
        }
        Rr3BoardFrameIn::Reply { id, err } => rr3_esp32_take_reply(once, id, err),
    }
}

/// 音频帧入环：首帧就绪与首次溢丢各打一行（会话内只打一次）。
fn rr3_esp32_take_audio(
    core: &Rr3Esp32AudioCore,
    once: &mut Rr3IngestLog,
    chunk: Rr3Esp32AudioChunk,
) {
    core.chunks.fetch_add(1, Ordering::Relaxed);
    rr3_audio_ready_once(once, chunk.rate);
    let samples = rr3_s16le_decode(&chunk.samples);
    let mut ring = core.ring.lock().unwrap_or_else(|p| p.into_inner());
    ring.rr3_ring_push(&samples, core.channels as usize);
    rr3_overflow_once(once, ring.rr3_ring_dropped());
}

/// 首帧就绪打点（会话内只打一次）。
fn rr3_audio_ready_once(once: &mut Rr3IngestLog, rate: u32) {
    if once.ready {
        return;
    }
    once.ready = true;
    eprintln!("rr-hal-esp32-audio: 板面流就绪（实测 rate={rate} ch=2 s16le）");
}

/// 首次溢丢打点（会话内只打一次：稳态钟滑移损耗不刷屏）。
fn rr3_overflow_once(once: &mut Rr3IngestLog, dropped: u64) {
    if dropped == 0 || once.overflow {
        return;
    }
    once.overflow = true;
    eprintln!("rr-hal-esp32-audio: 环形缓冲开始溢丢最旧（板-宿主钟滑移稳态损耗，VAD/ASR 可容忍）");
}

/// 命令回执：业务失败逐条点名；成功回执只打首条（高频命令面不刷屏，首条
/// 已证明回执通道活着）。
fn rr3_esp32_take_reply(once: &mut Rr3IngestLog, id: u64, err: Option<String>) {
    match err {
        Some(e) => eprintln!("rr-hal-esp32-audio: 板面应答 id={id} 业务失败: {e}"),
        None => rr3_take_ack_log(once, id),
    }
}

/// 成功回执只打首条（首条已证明回执通道活着，高频面不刷屏）。
fn rr3_take_ack_log(once: &mut Rr3IngestLog, id: u64) {
    if once.ack {
        return;
    }
    once.ack = true;
    eprintln!("rr-hal-esp32-audio: 板面命令回执就绪（id={id} ok；后续成功回执不逐条打印）");
}

/// 故障双计数单点（连续/累计/核心错误数同拍加一）：过门失败与拆帧弃字节共用。
fn rr3_esp32_bump(core: &Rr3Esp32AudioCore, streak: &mut u64, total: &mut u64) {
    *streak += 1;
    *total += 1;
    core.errs.fetch_add(1, Ordering::Relaxed);
}

/// 四道门未过（帧界损坏/载荷 CRC 不符）：连续与累计双计数，首条与每千条点名。
fn rr3_esp32_miss(core: &Rr3Esp32AudioCore, streak: &mut u64, total: &mut u64, why: &str) {
    rr3_esp32_bump(core, streak, total);
    if rr3_err_log_now(*total) {
        eprintln!(
            "rr-hal-esp32-audio: 累计 {total} 帧未过门（连续 {streak}；帧界损坏/载荷 CRC 不符？）: {why}"
        );
    }
}

/// 拆帧器弃字节重扫：与门故障同族计数，文案点明弃字节数（线面坏段可见）。
fn rr3_esp32_lost(
    core: &Rr3Esp32AudioCore,
    streak: &mut u64,
    total: &mut u64,
    discarded: u64,
    why: &str,
) {
    rr3_esp32_bump(core, streak, total);
    if rr3_err_log_now(*total) {
        eprintln!(
            "rr-hal-esp32-audio: 累计 {total} 次拆帧失败（连续 {streak}，已弃 {discarded}B 重扫）: {why}"
        );
    }
}

#[cfg(test)]
mod tests;
