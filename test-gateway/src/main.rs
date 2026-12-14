//! `kanon-test-gateway`: serve recent prices, signed by test keys, as a
//! `RedStone` gateway would. See the crate's `README.md`.

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use kanon_test_gateway::{
    decimal, default_feeds, keys, price_url, refresh, serve, signer, Feed, State,
};

/// A RedStone-shaped gateway serving recent prices signed by test keys.
///
/// The keys are derived from one-byte seeds and anyone can sign with them, so a
/// feed registered with them as its roster carries test data and nothing else.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Where to listen.
    #[arg(
        long,
        default_value = "127.0.0.1:8090",
        env = "KANON_TEST_GATEWAY_LISTEN"
    )]
    listen: String,

    /// The seeds of the keys that sign, each in 1..=254, one package per key.
    /// Sign with fewer, or with seeds outside the registered roster, to watch
    /// the chain refuse.
    #[arg(long, value_delimiter = ',', default_value = "1,2,3,4,5")]
    seeds: Vec<u8>,

    /// A feed to serve, as ID=SOURCE: the feed id to sign under and the price
    /// source's id for the asset. Repeat for more. Unset, TEST-BTC, TEST-ETH,
    /// TEST-SOL, TEST-XMR and TEST-ZEC, from bitcoin, ethereum, solana, monero
    /// and zcash.
    #[arg(long = "feed", value_parser = Feed::parse)]
    feeds: Vec<Feed>,

    /// The data service answered for: the last segment of the request path.
    #[arg(long, default_value = "redstone-primary-prod")]
    data_service: String,

    /// The price source: a CoinGecko-compatible API's base URL.
    #[arg(long, default_value = "https://api.coingecko.com/api/v3")]
    source: String,

    /// Date every package this many seconds in the past. For a chain whose
    /// blocks can be minutes apart: its clock is its last block's time, and a
    /// package more than three minutes ahead of it is refused until the next
    /// block. Keep it well inside the feed's window.
    #[arg(long, default_value_t = 0)]
    behind_secs: u64,

    /// Seconds between price fetches. The free API allows a few a minute.
    #[arg(long, default_value_t = 60)]
    refresh_secs: u64,

    /// Print the signers to register, then exit without serving.
    #[arg(long)]
    roster: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(seed) = args.seeds.iter().find(|seed| !(1..=254).contains(*seed)) {
        eprintln!("kanon-test-gateway: seed {seed} is outside 1..=254");
        return ExitCode::from(2);
    }
    let feeds = if args.feeds.is_empty() {
        default_feeds()
    } else {
        args.feeds
    };
    let keys = keys(&args.seeds);

    println!("signers (seed: address), every one publicly derivable:");
    for (seed, key) in args.seeds.iter().zip(&keys) {
        println!("  {seed}: {}", signer(key));
    }
    if args.roster {
        return ExitCode::SUCCESS;
    }

    let listener = match tokio::net::TcpListener::bind(&args.listen).await {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!(
                "kanon-test-gateway: cannot listen on {}: {error}",
                args.listen
            );
            return ExitCode::FAILURE;
        }
    };
    let local = listener
        .local_addr()
        .map_or_else(|_| args.listen.clone(), |a| a.to_string());
    println!(
        "serving {} at http://{local}/data-packages/latest/{}",
        feeds
            .iter()
            .map(|feed| feed.id.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        args.data_service
    );

    let state = Arc::new(State {
        prices: tokio::sync::RwLock::new(std::collections::BTreeMap::new()),
        keys,
        data_service: args.data_service,
        behind_ms: args.behind_secs.saturating_mul(1000),
    });

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("kanon-test-gateway")
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            eprintln!("kanon-test-gateway: cannot build an HTTP client: {error}");
            return ExitCode::FAILURE;
        }
    };
    let url = price_url(&args.source, &feeds);
    let every = Duration::from_secs(args.refresh_secs.max(1));
    let prices = Arc::clone(&state);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        loop {
            tick.tick().await;
            match refresh(&client, &url, &feeds, &prices).await {
                Ok(count) => {
                    let now = prices.prices.read().await;
                    let summary: Vec<String> = now
                        .iter()
                        .map(|(feed, value)| format!("{feed} {}", decimal(*value)))
                        .collect();
                    println!("prices: {count} fetched; {}", summary.join(", "));
                }
                Err(error) => eprintln!("prices: {error}; serving the last ones fetched"),
            }
        }
    });

    tokio::select! {
        result = serve(listener, state) => {
            if let Err(error) = result {
                eprintln!("kanon-test-gateway: stopped accepting: {error}");
            }
            ExitCode::FAILURE
        }
        _ = tokio::signal::ctrl_c() => ExitCode::SUCCESS,
    }
}
