mod import_recovers_token_and_updates_dns;
mod mint_publish_and_resolve_dns;
mod revoke_root_promotes_competing_token_dns;
mod revoke_stops_dns_resolution_and_returns_nxdomain;
mod transfer_auto_updates_and_resolves_dns;
mod transfer_revokes_dns_and_resolves_nxdomain;

use crate::dns_nostr_server_e2e::utils::{dns_client::DnsClient, server_process::ManagedServer};
use crate::dns_nostr_wallet_e2e::utils::wallet_cli::WalletCli;
use crate::utils::{
    config::E2eConfig,
    regtest_bitcoin::RegtestBitcoinClient,
    scenario_runner::{report_step, ScenarioError},
};

pub async fn run_all(
    config: &E2eConfig,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<usize, ScenarioError> {
    let server = ManagedServer::start(config)
        .await
        .map_err(|error| ("wallet_server::startup", error))?;

    let dns_client = DnsClient::new(config.dns_server_addr);
    let wallet_cli = WalletCli::new(config);

    let result = run_scenarios(config, &dns_client, &wallet_cli, bitcoin_client).await;
    if result.is_err() {
        let server_stderr = server.captured_stderr();
        if !server_stderr.trim().is_empty() {
            eprintln!("--- dns_nostr_server stderr ---\n{}", server_stderr.trim());
        }
    }
    result
}

async fn run_scenarios(
    config: &E2eConfig,
    dns_client: &DnsClient,
    wallet_cli: &WalletCli<'_>,
    bitcoin_client: &RegtestBitcoinClient,
) -> Result<usize, ScenarioError> {
    let mut passed = 0;
    passed += report_step(
        "wallet_server::mint_publish_and_resolve_dns",
        mint_publish_and_resolve_dns::run(config, dns_client, wallet_cli, bitcoin_client).await,
    )?;
    passed += report_step(
        "wallet_server::import_recovers_token_and_updates_dns",
        import_recovers_token_and_updates_dns::run(config, dns_client, wallet_cli, bitcoin_client)
            .await,
    )?;
    passed += report_step(
        "wallet_server::transfer_revokes_dns_and_resolves_nxdomain",
        transfer_revokes_dns_and_resolves_nxdomain::run(
            config,
            dns_client,
            wallet_cli,
            bitcoin_client,
        )
        .await,
    )?;
    passed += report_step(
        "wallet_server::transfer_auto_updates_and_resolves_dns",
        transfer_auto_updates_and_resolves_dns::run(
            config,
            dns_client,
            wallet_cli,
            bitcoin_client,
        )
        .await,
    )?;
    passed += report_step(
        "wallet_server::revoke_stops_dns_resolution_and_returns_nxdomain",
        revoke_stops_dns_resolution_and_returns_nxdomain::run(
            config,
            dns_client,
            wallet_cli,
            bitcoin_client,
        )
        .await,
    )?;
    passed += report_step(
        "wallet_server::revoke_root_promotes_competing_token_dns",
        revoke_root_promotes_competing_token_dns::run(
            config,
            dns_client,
            wallet_cli,
            bitcoin_client,
        )
        .await,
    )?;
    Ok(passed)
}
