// SPDX-License-Identifier: Apache-2.0
//! `ctl.logs` 执行面（S41-2 自 `conn/ctl.rs` 按职责拆出，守 ⑯ 的 400 行管理档）。
//!
//! 参数 fail-closed、内存环与单元落盘两数据面选择、单帧上限检查；分派表仍住
//! `conn/ctl.rs`（接线与执行分离）。

use super::super::*;

/// 贴线时让信封把整帧顶过 1MiB——写侧回的是通用"超单帧上界"，读者看不到这里
/// 给的缩小手段（`tail`/`prefix`）。本常量由 `result_env_fits` 用例对真实构造器钉住。
const RR3_RPC_RESULT_MAX: usize = 64;

/// ctl.logs 的应答臂：查询 + **单帧上限检查**。
///
/// 读侧有 1MiB 载荷帽（`RR3_FRAMING_PLEN_CAP_DEFAULT`），写侧原先不检查——而环容量
/// 是装配单数据（`[runtime].log_ring_cap` 可调大），`tail=0`（不限）时一次查询就可能
/// 拼出超帽应答：客户端只看到"帧太长"，查不出是该缩小范围。这里在产侧当场拒并点名
/// 两条缩小手段，口径与参数坏形一致（fail-closed + 说清怎么做）。
pub(super) fn rr3_ctl_logs(params: &Value) -> Result<Value, (Rr3StatusCode, String)> {
    let (prefix, tail) = rr3_log_args(params)?;
    let lines = rr3_log_pick(params, &prefix, tail)?;
    let v = json!({ "lines": lines });
    let limit = rr_ipc::RR3_FRAMING_PLEN_CAP_DEFAULT
        - rr_ipc::RR3_BODY_TYPE_PREFIX_LEN
        - RR3_RPC_RESULT_MAX;
    let bytes = v.to_string().len();
    if bytes > limit {
        return Err((
            Rr3StatusCode::Invalid,
            format!(
                "ctl.logs 应答 {bytes}B 超出单帧上限（{limit}B，已扣类型前缀与 JSON-RPC 信封）：用 tail=<n> 或 prefix=<子串> 缩小范围"
            ),
        ));
    }
    Ok(v)
}

/// ctl.logs 数据面选择：`unit` 缺席 = 内存环；在册 = 该单元落盘日志尾读。
fn rr3_log_pick(
    params: &Value,
    prefix: &str,
    tail: usize,
) -> Result<Vec<String>, (Rr3StatusCode, String)> {
    let Some(v) = params.get("unit") else {
        return Ok(rr3_log_query(prefix, tail));
    };
    let Some(unit) = v.as_str() else {
        return Err((
            Rr3StatusCode::Invalid,
            format!("ctl.logs unit 应为字符串，收到 {v}"),
        ));
    };
    crate::rr3_unit_log_read(unit, prefix, tail).map_err(|e| (Rr3StatusCode::Invalid, e))
}

/// ctl.logs 参数（均可选）：`prefix` 子串过滤（空 = 不过滤），`tail` 尾行数
/// （0 = 不限）。坏形 fail-closed 拒——把输错的过滤条件静默折默认，会把
/// "参数写错"伪装成"没有匹配行"，排障时最贵的一类假象。
fn rr3_log_args(params: &Value) -> Result<(String, usize), (Rr3StatusCode, String)> {
    let prefix = match params.get("prefix") {
        None => String::new(),
        Some(v) => {
            let Some(s) = v.as_str() else {
                return Err((
                    Rr3StatusCode::Invalid,
                    format!("ctl.logs prefix 应为字符串，收到 {v}"),
                ));
            };
            s.to_string()
        }
    };
    let tail = match params.get("tail") {
        None => 0,
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err((
                    Rr3StatusCode::Invalid,
                    format!("ctl.logs tail 应为非负整数，收到 {v}"),
                ));
            };
            usize::try_from(n).unwrap_or(usize::MAX)
        }
    };
    Ok((prefix, tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ctl.logs 参数：缺省合法；坏形 fail-closed 拒（不静默折默认）。
    #[test]
    fn log_def_bad_shapes() {
        let (p, t) = rr3_log_args(&json!({})).expect("全缺省合法");
        assert!(p.is_empty() && t == 0);
        let (p, t) = rr3_log_args(&json!({"prefix": "启动摘要", "tail": 3})).expect("正例");
        assert_eq!((p.as_str(), t), ("启动摘要", 3));
        assert!(
            rr3_log_args(&json!({"prefix": 1})).is_err(),
            "prefix 非串须拒"
        );
        assert!(rr3_log_args(&json!({"tail": -1})).is_err(), "tail 负数须拒");
        assert!(
            rr3_log_args(&json!({"tail": "x"})).is_err(),
            "tail 非数须拒"
        );
    }

    /// ctl.logs unit 选择面：缺省走内存环；非串/非法单元名 fail-closed 拒。
    #[test]
    fn log_pick_unit() {
        assert!(rr3_log_pick(&json!({}), "", 0).is_ok(), "unit 缺席走内存环");
        let e = rr3_log_pick(&json!({"unit": 1}), "", 0).unwrap_err().1;
        assert!(e.contains("unit"), "非串点名: {e}");
        let e = rr3_log_pick(&json!({"unit": "brain"}), "", 0)
            .unwrap_err()
            .1;
        assert!(e.contains("rr3-"), "非法单元名点名: {e}");
    }

    /// 信封预留不得低估真实构造（id 取最大、result 取空对象）：低估会让贴线应答
    /// 绕过 ctl.logs 的缩小提示，落到写侧的通用超帽错误。
    #[test]
    fn result_env_fits() {
        let env = rr3_rpc_build_result(u64::MAX, &json!({}));
        assert!(
            env.len() <= RR3_RPC_RESULT_MAX,
            "信封 {}B 超过预留 {RR3_RPC_RESULT_MAX}B",
            env.len()
        );
    }
}
