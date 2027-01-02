// SPDX-License-Identifier: Apache-2.0
//! linux_pwm 的单测（自同名单测模块原样抽出，判据不变）：假 sysfs 树上的
//! 角度映射/反演往返、ensure 落定、Drop 停脉冲与通道归还，不触真硬件。

use super::*;

/// 假 sysfs 树：pwm 目录已在位（通道先前已导出的形状，ensure 不走 export 路）
fn fake_chip_in_place(root: &Path, chip: u32, channel: u32) -> PathBuf {
    let chip_dir = root.join(format!("pwmchip{chip}"));
    let pwm_dir = chip_dir.join(format!("pwm{channel}"));
    std::fs::create_dir_all(&pwm_dir).unwrap();
    for f in ["export", "unexport"] {
        std::fs::write(chip_dir.join(f), "").unwrap();
    }
    for f in ["period", "duty_cycle", "enable"] {
        std::fs::write(pwm_dir.join(f), "").unwrap();
    }
    pwm_dir
}

fn temp_root(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rr3-hal-pwm-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn read_u64(p: &Path) -> u64 {
    // 空文件记 0："没碰过"验证路径（drop 不写 enable）文件零字节，
    // trim 后空串 parse 会 panic——语义上空 = 从未写 = 0
    let s = std::fs::read_to_string(p).unwrap();
    let t = s.trim();
    if t.is_empty() {
        0
    } else {
        t.parse().unwrap()
    }
}

#[test]
fn duty_maps_linearly() {
    assert_eq!(servo_duty_ns(0).unwrap(), RR3_SERVO_PULSE_MIN_NS);
    assert_eq!(servo_duty_ns(90).unwrap(), 1_500_000, "中位 90° = 1.5ms");
    assert_eq!(servo_duty_ns(180).unwrap(), RR3_SERVO_PULSE_MAX_NS);
    assert_eq!(servo_duty_ns(45).unwrap(), 1_000_000, "45° = 1.0ms");
    // 整数运算的截断方向：向下取整（脉宽略短，绝不越出 2.5ms 上界）
    assert_eq!(servo_duty_ns(1).unwrap(), 511_111);
    assert_eq!(servo_duty_ns(179).unwrap(), 2_488_888);
}

#[test]
fn duty_rej_out_angle() {
    for bad in [181i16, 200, 360, i16::MAX] {
        let e = servo_duty_ns(bad).unwrap_err();
        assert!(
            matches!(e, Rr3HalError::InvalidParam(ref s)
                if s.rr3_err_text_as_str().contains("180")),
            "越域角 {bad} 要点名物理域: {e}"
        );
    }
}

/// 反演对映射全域往返恒等（整数式精确，无累积误差）
#[test]
fn angle_duty_domain() {
    for deg in 0..=RR3_SERVO_ANGLE_MAX_DEG as i16 {
        let duty = servo_duty_ns(deg).unwrap() as u64;
        assert_eq!(servo_angle_of_duty(duty).unwrap(), deg as u16, "deg={deg}");
    }
}

#[test]
fn angle_rej_out_band() {
    for bad in [0u64, 499_999, 2_500_001, RR3_SERVO_PERIOD_NS as u64] {
        let e = servo_angle_of_duty(bad).unwrap_err();
        assert!(
            matches!(e, Rr3HalError::InvalidParam(ref s)
                if s.rr3_err_text_as_str().contains("脉宽映射域")),
            "域外占空比 {bad} 要点名: {e}"
        );
    }
}

/// 通道已在位（不写 export）：ensure 落定全量配置 → 探活读回中位 90°，
/// 与 sim 后端"初始角 90°"观测一致（R11 换装判据：编排零改动）。
#[test]
fn ensure_reads_neutral() {
    let root = temp_root("in-place");
    let pwm_dir = fake_chip_in_place(&root, 0, 0);
    let dev = Rr3LinuxPwmServo::rr3_pwm_servo_new(&root, 0, 0);
    assert_eq!(
        dev.angle().unwrap(),
        90,
        "探活读回中位——sim/linux 两后端同观测"
    );
    assert_eq!(
        read_u64(&pwm_dir.join("period")),
        RR3_SERVO_PERIOD_NS as u64
    );
    assert_eq!(read_u64(&pwm_dir.join("duty_cycle")), 1_500_000);
    assert_eq!(read_u64(&pwm_dir.join("enable")), 1);
    assert_eq!(
        std::fs::read_to_string(root.join("pwmchip0/export")).unwrap(),
        "",
        "通道先前在位，不写 export"
    );
    drop(dev);
    assert_eq!(read_u64(&pwm_dir.join("enable")), 0, "Drop 停发脉冲");
    assert_eq!(
        std::fs::read_to_string(root.join("pwmchip0/unexport")).unwrap(),
        "",
        "不是自己导出的，不归还"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// set_angle 落占空比 + 反演回读一致；越域角回错且不改现状
#[test]
fn set_duty_reads_back() {
    let root = temp_root("set");
    let pwm_dir = fake_chip_in_place(&root, 0, 1);
    let mut dev = Rr3LinuxPwmServo::rr3_pwm_servo_new(&root, 0, 1);
    dev.set_angle(45).unwrap();
    assert_eq!(read_u64(&pwm_dir.join("duty_cycle")), 1_000_000);
    assert_eq!(dev.angle().unwrap(), 45);
    assert!(
        dev.readback_observed(),
        "duty_cycle 反演为硬件观测（V1 动作腿）"
    );
    assert_eq!(
        read_u64(&pwm_dir.join("period")),
        RR3_SERVO_PERIOD_NS as u64,
        "set_angle 不重写周期（ensure 已落定）"
    );
    let e = dev.set_angle(181).unwrap_err();
    assert!(matches!(e, Rr3HalError::InvalidParam(_)), "{e}");
    assert_eq!(
        read_u64(&pwm_dir.join("duty_cycle")),
        1_000_000,
        "回错不落写"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// 停轴后再下发角度必须重新使能脉冲（与 sim 后端"set_angle 清停轴态"同语义；
/// 否则超时停轴后指令只改占空比不回输出，舵机不动而读回假称到位）。
#[test]
fn stop_then_set_resumes() {
    let root = temp_root("resume");
    let pwm_dir = fake_chip_in_place(&root, 0, 1);
    let mut dev = Rr3LinuxPwmServo::rr3_pwm_servo_new(&root, 0, 1);
    dev.set_angle(45).unwrap();
    dev.stop().unwrap();
    assert_eq!(read_u64(&pwm_dir.join("enable")), 0, "stop 撤销脉冲");
    dev.set_angle(30).unwrap();
    assert_eq!(
        read_u64(&pwm_dir.join("enable")),
        1,
        "停轴后下发角度须重新使能输出"
    );
    assert_eq!(dev.angle().unwrap(), 30);
    std::fs::remove_dir_all(&root).unwrap();
}

/// 通道未导出：ensure 写 export，等目录出现后配置；Drop 归还自己导出的通道。
/// 假 sysfs 不会自动建目录，由看护线程在 export 被写入后补建（仿真内核行为）。
#[test]
fn ensure_drop_returns() {
    let root = temp_root("export");
    let chip_dir = root.join("pwmchip0");
    std::fs::create_dir_all(&chip_dir).unwrap();
    for f in ["export", "unexport"] {
        std::fs::write(chip_dir.join(f), "").unwrap();
    }
    let watch_dir = chip_dir.clone();
    let watcher = std::thread::spawn(move || {
        for _ in 0..1000 {
            let exported = std::fs::read_to_string(watch_dir.join("export")).unwrap_or_default();
            if exported.trim() == "0" {
                let d = watch_dir.join("pwm0");
                std::fs::create_dir_all(&d).unwrap();
                for f in ["period", "duty_cycle", "enable"] {
                    std::fs::write(d.join(f), "").unwrap();
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("看护线程: export 未被写入");
    });
    let dev = Rr3LinuxPwmServo::rr3_pwm_servo_new(&root, 0, 0);
    assert_eq!(dev.angle().unwrap(), 90);
    watcher.join().unwrap();
    assert_eq!(
        std::fs::read_to_string(chip_dir.join("export"))
            .unwrap()
            .trim(),
        "0"
    );
    drop(dev);
    assert_eq!(
        std::fs::read_to_string(chip_dir.join("unexport"))
            .unwrap()
            .trim(),
        "0",
        "自己导出的通道在 Drop 归还"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// 未使用即丢弃（选择函数构造 → 探活前失败退出的路径）：不碰任何文件
#[test]
fn drop_use_nothing() {
    let root = temp_root("unused");
    let pwm_dir = fake_chip_in_place(&root, 2, 0);
    let dev = Rr3LinuxPwmServo::rr3_pwm_servo_new(&root, 2, 0);
    drop(dev);
    assert_eq!(read_u64(&pwm_dir.join("enable")), 0, "空文件解析为 0");
    std::fs::remove_dir_all(&root).unwrap();
}

/// sysfs 读数带上界（批823）：超界按坏挂载/误指拒，不整读。
#[test]
fn read_cap_oversize() {
    let root = temp_root("readcap");
    let p = root.join("duty_cycle");
    std::fs::write(&p, vec![b'9'; (RR3_PWM_READ_MAX + 1) as usize]).unwrap();
    let e = pwm_read_text(&p).expect_err("超界读数必须拒");
    assert!(
        matches!(&e, Rr3HalError::InvalidParam(s) if s.rr3_err_text_as_str().contains("超上界")),
        "{e}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
