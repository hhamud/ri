//! Performance benchmarks for context accounting

use criterion::{black_box, criterion_group, criterion_main, BenchmarkId, Criterion};
use ri_sdk::context::{count_history_tokens, ContextConfig, TiktokenEstimator, WordCountEstimator};
use ri_sdk::session::ChatMessageWrapper;

/// Create test messages
fn create_messages(count: usize) -> Vec<ChatMessageWrapper> {
    (0..count)
        .map(|i| {
            if i % 2 == 0 {
                ChatMessageWrapper::user(format!(
                    "User message number {} with some content to make it longer",
                    i
                ))
            } else {
                ChatMessageWrapper::assistant(format!(
                    "Assistant response number {} with detailed explanation",
                    i
                ))
            }
        })
        .collect()
}

fn benchmark_context_processing(c: &mut Criterion) {
    let mut group = c.benchmark_group("context_processing");
    let estimator = WordCountEstimator;

    for size in [10, 50, 100, 500].iter() {
        let messages = create_messages(*size);

        // The request budget check runs on every round-trip.
        group.bench_with_input(BenchmarkId::new("accounting", size), size, |b, _| {
            let config = ContextConfig::with_context_window(128_000);
            b.iter(|| config.utilization(count_history_tokens(&estimator, black_box(&messages))));
        });
    }

    group.finish();
}

fn benchmark_token_estimation(c: &mut Criterion) {
    let mut group = c.benchmark_group("token_estimation");

    for size in [10, 100, 1000].iter() {
        let messages = create_messages(*size);

        group.bench_with_input(BenchmarkId::new("estimate_tokens", size), size, |b, _| {
            let estimator = WordCountEstimator;
            b.iter(|| count_history_tokens(&estimator, black_box(&messages)));
        });

        // tiktoken init is not part of this benchmark: the engine builds the
        // estimator once per request and reuses it for every budget check.
        group.bench_with_input(
            BenchmarkId::new("estimate_tokens_tiktoken", size),
            size,
            |b, _| {
                let estimator = TiktokenEstimator::new().expect("tiktoken");
                b.iter(|| count_history_tokens(&estimator, black_box(&messages)));
            },
        );
    }

    group.finish();
}

criterion_group!(
    benches,
    benchmark_context_processing,
    benchmark_token_estimation
);
criterion_main!(benches);
