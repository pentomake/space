use space_proto::{UsageBucket, UsageStreak, UsageSummary, UsageTotals};
use space_ui::{share_card, theme::Theme};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn sample_summary() -> UsageSummary {
    let today = 20_000i64;
    let weekday = (today + 4).rem_euclid(7);
    let start = today - 52 * 7 - weekday;
    let mut lifetime = UsageTotals::default();
    let mut daily = Vec::new();
    for day in start..=today {
        let seed = ((day * 37 + 11) % 13) as u64;
        let input = if seed < 4 { 0 } else { seed * 1_400 };
        let output = input / 4;
        lifetime.input += input;
        lifetime.output += output;
        lifetime.runs += (input > 0) as u64;
        daily.push(UsageBucket {
            label: String::new(),
            at: day * DAY_MS,
            input,
            output,
        });
    }
    let peak = daily
        .iter()
        .max_by_key(|bucket| bucket.total())
        .cloned()
        .expect("a year of buckets");
    UsageSummary {
        lifetime,
        peak_day: Some(peak),
        by_model: Vec::new(),
        daily,
        streak: UsageStreak {
            current: 12,
            longest: 21,
            active_days: 168,
        },
    }
}

fn main() {
    let directory = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let summary = sample_summary();
    let card = share_card::ShareCard {
        name: "Merve",
        avatar: None,
        summary: Some(&summary),
    };
    for (label, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
        let png = share_card::png(&card, &theme).expect("the card renders");
        let path = format!("{directory}/space-activity-{label}.png");
        std::fs::write(&path, png).expect("the card is written");
        println!("wrote {path}");
    }
}
