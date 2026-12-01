//! The agent against a real model server (ignored by default).
use serde_json::json;
use zeta_agent::fake::RecordingExecutor;
use zeta_agent::{Agent, AgentConfig, LlmClient, LlmConfig};
use zeta_client::{op_tools, system_prompt};
use zeta_core::ops::{OpResult, SourceInfo};
use zeta_core::port::Tuning;
use zeta_core::types::{Capabilities, Claim, Hz, SampleFormat, SourceId};

const GUIDE_MD: &str = include_str!("../../../OPERATING.md");

#[tokio::test]
#[ignore = "needs an LLM at ZETA_LIVE_LLM_URL"]
async fn live_llm_tunes_a_source() {
    let Ok(url) = std::env::var("ZETA_LIVE_LLM_URL") else {
        eprintln!("skipped: set ZETA_LIVE_LLM_URL");
        return;
    };
    let model = std::env::var("ZETA_LIVE_LLM_MODEL").unwrap_or_else(|_| "default".to_string());
    let llm = LlmClient::new(LlmConfig::new(url, model)).unwrap();
    let cfg = AgentConfig::new(
        system_prompt(GUIDE_MD),
        op_tools(&zeta_core::ops::schema(), GUIDE_MD),
    );
    let sources = OpResult::Sources(vec![SourceInfo {
        id: SourceId("hackrf0".into()),
        capabilities: Capabilities {
            tune_min_hz: Claim::Asserted(Hz(1_000_000)),
            tune_max_hz: Claim::Asserted(Hz(6_000_000_000)),
            max_bandwidth_hz: Claim::Asserted(Hz(20_000_000)),
            formats: vec![SampleFormat::Ci8],
            channels: 1,
            rx: true,
            tx: true,
            remote: false,
            push: false,
            usable_fraction: Claim::Asserted(1.0),
            depths: vec![],
            sweep: None,
        },
        current: None,
        holders: vec![],
        elastic: vec![],
        pin: None,
        fault: None,
        bank: None,
        gain: None,
        input: None,
        stats: None,
        worker: None,
        ring: None,
        position: None,
        depth: None,
        sweeps: vec![],
        scans_waiting: vec![],
        capture_policy: Default::default(),
    }]);
    let tuning = OpResult::Tuning(Tuning {
        center_hz: Hz(101_500_000),
        bandwidth_hz: Hz(200_000),
    });
    let exec = RecordingExecutor::new(vec![
        ("source_list", Ok(serde_json::to_value(sources).unwrap())),
        ("source_ensure", Ok(serde_json::to_value(tuning).unwrap())),
    ]);
    let agent = Agent::new(llm, &exec, cfg);

    let outcome = agent
        .run("tune hackrf0 to 101.5 MHz with 200 kHz bandwidth")
        .await;
    eprintln!("outcome: {outcome:#?}");
    let calls = exec.calls.lock().unwrap().clone();
    let want = json!({"op":"source_ensure","source":"hackrf0","center_hz":101500000,"bandwidth_hz":200000,"replace":[]});
    assert!(calls.contains(&want), "executor calls: {calls:#?}");
}
