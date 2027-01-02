// SPDX-License-Identifier: Apache-2.0
//! linux（sysfs PWM）舵机后端：SG90 硬件 PWM。
//!
//! 编译门单重 `target_os = "linux"`——纯 std（sysfs），无外部依赖。验证面 = 宿主 gate
//! （x86_64-linux 同过平台门：check/test/clippy）+ 交叉腿随 rrd 编译 + 板上
//! `cargo test -p rr-hal`（临时目录假 sysfs 树，不触真硬件）。
//!
//! 接口：`/sys/class/pwm/pwmchipN/{export,unexport,pwmM/…}`。SG90：50Hz（20ms），脉宽
//! 0.5–2.5ms 线性映射 0–180°；通道经 `RR3_HAL_PWM_CHIP` / `RR3_HAL_PWM_CHANNEL` 选。
//!
//! boot：真件档显式 `RR3_HAL_BACKEND=linux` 后，探活读 [`crate::Rr3PwmServo::angle`] 触发
//! 首次 ensure——芯片/通道不在位显式报错，rr3-act 按"能力缺失显式回错"exit(1)。取通道即
//! 落定全量配置（50Hz + 中位 90° 脉宽 + 使能），与 sim 后端同语义；Drop 停脉冲 + 归还通道。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::{Rr3ErrText, Rr3HalError, Rr3PwmServo};

/// 内核 pwm sysfs 挂载点（构造参数是测试/夹具的根目录接缝，不另设环境变量）
pub const RR3_PWM_SYSFS_ROOT_DEFAULT: &str = "/sys/class/pwm";

/// SG90 定案参数（R22，方案 §5.5.2 接线 1）：PWM 周期 20ms（50Hz）
pub const RR3_SERVO_PERIOD_NS: u32 = 20_000_000;
/// SG90 脉宽下界 0.5ms ↔ 0°
pub const RR3_SERVO_PULSE_MIN_NS: u32 = 500_000;
/// SG90 脉宽上界 2.5ms ↔ 180°
pub const RR3_SERVO_PULSE_MAX_NS: u32 = 2_500_000;
/// SG90 物理角域上限：越域显式回错、不静默 clamp（行程裁决在执行轴档案的
/// lo/hi——批N3 件五门 g 收敛后经 RR3_ACT_AXIS_STATE 注入模块、板侧经生成表
/// axis_gen.rs，这里钉的是舵机物理域——两者都越才到得了这一层）
pub const RR3_SERVO_ANGLE_MAX_DEG: u16 = 180;

/// 取通道所有权时落定的初始角（与 sim 后端"初始角 90°（中位）"同语义）
const SERVO_NEUTRAL_DEG: i16 = 90;
/// export 写入后等 `pwmN` 目录出现的上限（内核 workqueue 异步建目录，板上实测毫秒级）
const PWM_EXPORT_TIMEOUT: Duration = Duration::from_millis(1000);
/// 目录出现轮询间隔
const PWM_EXPORT_POLL: Duration = Duration::from_millis(10);

/// 规范逻辑角 → 脉宽（ns）：0.5–2.5ms 线性映射 0–180°，整数运算。
/// Pi 轴档规范角与物理角恒等（pan 60..120）；负角/越域回
/// [`Rr3HalError::InvalidParam`] 点名，不静默 clamp。
fn servo_duty_ns(deg: i16) -> Result<u32, Rr3HalError> {
    if deg < 0 || deg > RR3_SERVO_ANGLE_MAX_DEG as i16 {
        return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
            "SG90 角域 0..={RR3_SERVO_ANGLE_MAX_DEG}，收到 {deg}°——越域显式回错不静默 clamp（行程裁决在执行轴档案 lo/hi）"
        ))));
    }
    let span = RR3_SERVO_PULSE_MAX_NS - RR3_SERVO_PULSE_MIN_NS;
    Ok(RR3_SERVO_PULSE_MIN_NS + (deg as u32 * span) / RR3_SERVO_ANGLE_MAX_DEG as u32)
}

/// 脉宽（ns）→ 角度：[`servo_duty_ns`] 的精确反演（四舍五入整数式；
/// 对 `servo_duty_ns` 的全部输出往返恒等）。域外回错点名——通道被外部进程
/// 改写或尚未配置时诚实暴露，不编一个角。
fn servo_angle_of_duty(duty: u64) -> Result<u16, Rr3HalError> {
    let span = (RR3_SERVO_PULSE_MAX_NS - RR3_SERVO_PULSE_MIN_NS) as u64;
    let min = RR3_SERVO_PULSE_MIN_NS as u64;
    if !(min..=min + span).contains(&duty) {
        return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
            "pwm 占空比 {duty}ns 不在 SG90 脉宽映射域 [{RR3_SERVO_PULSE_MIN_NS}, {RR3_SERVO_PULSE_MAX_NS}]ns——通道被外部改写或尚未配置"
        ))));
    }
    Ok((((duty - min) * RR3_SERVO_ANGLE_MAX_DEG as u64 + span / 2) / span) as u16)
}

/// pwm 读数上界（64 字节）：sysfs 读数是十进制整数；超界即坏挂载或误指——
/// 整读会把内容体量带进模块线程（批823）。
const RR3_PWM_READ_MAX: u64 = 64;

fn pwm_read_u64(path: &Path) -> Result<u64, Rr3HalError> {
    let s = pwm_read_text(path)?;
    s.trim().parse::<u64>().map_err(|e| {
        rr3_pwm_err(format!(
            "pwm {:?} 内容 {:?} 不是合法读数: {e}",
            path.display(),
            s.trim()
        ))
    })
}

/// 带帽读尽 + UTF-8（sysfs 短文本）：读错/超界/非 UTF-8 分别点名。
fn pwm_read_text(path: &Path) -> Result<String, Rr3HalError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(RR3_PWM_READ_MAX + 1).read_to_end(&mut bytes))
        .map_err(|e| rr3_pwm_err(format!("pwm 读 {:?} 失败: {e}", path.display())))?;
    if bytes.len() as u64 > RR3_PWM_READ_MAX {
        return Err(rr3_pwm_err(format!(
            "pwm 读 {:?} 超上界 {RR3_PWM_READ_MAX} 字节（坏挂载或误指）",
            path.display()
        )));
    }
    String::from_utf8(bytes)
        .map_err(|e| rr3_pwm_err(format!("pwm {:?} 非 UTF-8: {e}", path.display())))
}

/// 硬件面错误构造单点（本文件多处同形包装）。
fn rr3_pwm_err(msg: String) -> Rr3HalError {
    Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&msg))
}

fn pwm_write(path: &Path, val: impl std::fmt::Display) -> Result<(), Rr3HalError> {
    std::fs::write(path, format!("{val}\n")).map_err(|e| {
        Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
            "pwm 写 {val} 到 {:?} 失败: {e}（权限不足或通道不在位）",
            path.display()
        )))
    })
}

/// linux sysfs PWM 舵机（[`crate::Rr3PwmServo`] 的 linux 后端）。
///
/// 选择函数（[`crate::backend::rr3_hal_servo`]）不触设备：构造只算路径，
/// 导出与全量配置延迟到首次 trait 调用（与 alsa 后端 open 延迟同形）。
pub struct Rr3LinuxPwmServo {
    root: PathBuf,
    chip: u32,
    channel: u32,
    /// None = 尚未 ensure；Some(we_exported) = 已就绪（we_exported 记通道是
    /// 本进程导出的还是先前已在位——Drop 只归还自己导出的）
    ensured: Mutex<Option<bool>>,
}

impl Rr3LinuxPwmServo {
    /// 指定根/芯片/通道构造（选择函数从生效物理绑定取 `pwm_chip`/`pwm_channel`，
    /// 批D④ fail-closed——芯片/通道没有代码缺省，描述符/env 都没给就在选择面
    /// 点名；测试用假 sysfs 树也走这里，不触真硬件）
    pub fn rr3_pwm_servo_new(root: &Path, chip: u32, channel: u32) -> Self {
        Self {
            root: root.to_path_buf(),
            chip,
            channel,
            ensured: Mutex::new(None),
        }
    }

    fn chip_dir(&self) -> PathBuf {
        self.root.join(format!("pwmchip{}", self.chip))
    }

    fn pwm_dir(&self) -> PathBuf {
        self.chip_dir().join(format!("pwm{}", self.channel))
    }

    /// 首次使用：按需导出 + 落定全量配置（周期/中位脉宽/使能）。
    /// `ensured` 由调用方在持锁状态下传入——本函数只在 ensure 路径上跑一次。
    fn ensure(&self, ensured: &mut Option<bool>) -> Result<(), Rr3HalError> {
        if ensured.is_some() {
            return Ok(());
        }
        let we_exported = self.rr3_export()?;
        if let Err(e) = self.rr3_configure() {
            if we_exported {
                self.rr3_unexport();
            }
            return Err(e);
        }
        *ensured = Some(we_exported);
        Ok(())
    }

    /// 归还本实例导出的通道（Drop 与配置失败回滚共用）。
    fn rr3_unexport(&self) {
        let _ = std::fs::write(
            self.chip_dir().join("unexport"),
            format!("{}\n", self.channel),
        );
    }

    /// 按需导出通道（已在位不写 export；等目录出现有超时）。返回是否由本实例
    /// 导出——Drop 只归还自己导出的通道。
    fn rr3_export(&self) -> Result<bool, Rr3HalError> {
        let dir = self.pwm_dir();
        if dir.exists() {
            return Ok(false);
        }
        let export_path = self.chip_dir().join("export");
        std::fs::write(&export_path, format!("{}\n", self.channel))
            .map_err(|e| {
                Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(&format!(
                    "pwm 导出通道 {} 写 {:?} 失败: {e}（芯片不在位——dtoverlay=pwm-2chan 未开，或权限不足）",
                    self.channel,
                    export_path.display()
                )))
            })
            .and_then(|()| rr3_pwm_await(&dir))?;
        Ok(true)
    }

    /// 落定全量配置：周期仅在变化时重写（重写前先归零占空比——旧 duty > 新
    /// period 会被内核 EINVAL 拒；读不到/读成垃圾按 0 处理走全量写），然后中位
    /// 脉宽 + 使能。
    fn rr3_configure(&self) -> Result<(), Rr3HalError> {
        let dir = self.pwm_dir();
        rr3_pwm_period(&dir)?;
        rr3_pwm_start(&dir)
    }
}

/// 中位脉宽 + 使能（周期已在位；探活读回与 sim 同观测的落点）。
fn rr3_pwm_start(dir: &Path) -> Result<(), Rr3HalError> {
    pwm_write(&dir.join("duty_cycle"), servo_duty_ns(SERVO_NEUTRAL_DEG)?)?;
    pwm_write(&dir.join("enable"), 1)
}

/// 周期落定：仅在变化时重写（重写前先归零占空比——旧 duty > 新 period 会被
/// 内核 EINVAL 拒；读不到/读成垃圾按 0 处理走全量写）。
fn rr3_pwm_period(dir: &Path) -> Result<(), Rr3HalError> {
    if pwm_read_u64(&dir.join("period")).unwrap_or(0) != RR3_SERVO_PERIOD_NS as u64 {
        rr3_pwm_renew(dir)?;
    }
    Ok(())
}

/// 全量重写周期：先归零占空比（旧 duty > 新 period 会被内核 EINVAL 拒）。
fn rr3_pwm_renew(dir: &Path) -> Result<(), Rr3HalError> {
    pwm_write(&dir.join("duty_cycle"), 0)?;
    pwm_write(&dir.join("period"), RR3_SERVO_PERIOD_NS)
}

/// 等 `pwmN` 目录出现（内核 workqueue 异步建目录，超时即点名 sysfs 异常）。
fn rr3_pwm_await(dir: &Path) -> Result<(), Rr3HalError> {
    let t0 = Instant::now();
    while !dir.exists() {
        if t0.elapsed() >= PWM_EXPORT_TIMEOUT {
            return Err(Rr3HalError::InvalidParam(Rr3ErrText::rr3_err_text_new(
                &format!(
                    "pwm 导出后 {:?} 未在 {}ms 内出现（内核 sysfs 异常）",
                    dir.display(),
                    PWM_EXPORT_TIMEOUT.as_millis()
                ),
            )));
        }
        std::thread::sleep(PWM_EXPORT_POLL);
    }
    Ok(())
}

impl Drop for Rr3LinuxPwmServo {
    fn drop(&mut self) {
        let ensured = self
            .ensured
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let Some(we_exported) = ensured else {
            return; // 从未使用：选择函数构造后直接丢弃的实例不碰任何文件
        };
        // 停发脉冲（进程退出后舵机不被未知占空比维持）；错误全忽略——
        // Drop 里的写失败无从上报，真件档验收关注板上实况
        let _ = std::fs::write(self.pwm_dir().join("enable"), "0\n");
        if we_exported {
            self.rr3_unexport();
        }
    }
}

impl Rr3PwmServo for Rr3LinuxPwmServo {
    fn set_angle(&mut self, deg: i16) -> Result<(), Rr3HalError> {
        let duty = servo_duty_ns(deg)?;
        let mut guard = self.ensured.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure(&mut guard)?;
        let dir = self.pwm_dir();
        pwm_write(&dir.join("duty_cycle"), duty)?;
        pwm_write(&dir.join("enable"), 1)
    }

    fn angle(&self) -> Result<i16, Rr3HalError> {
        let mut guard = self.ensured.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure(&mut guard)?;
        let duty = pwm_read_u64(&self.pwm_dir().join("duty_cycle"))?;
        servo_angle_of_duty(duty).map(|d| d as i16)
    }

    fn stop(&mut self) -> Result<(), Rr3HalError> {
        let mut guard = self.ensured.lock().unwrap_or_else(|p| p.into_inner());
        self.ensure(&mut guard)?;
        pwm_write(&self.pwm_dir().join("enable"), 0)?;
        pwm_write(&self.pwm_dir().join("duty_cycle"), 0)
    }

    fn readback_observed(&self) -> bool {
        true
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
