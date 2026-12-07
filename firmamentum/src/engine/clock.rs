use crate::state::{Ns, Session};
use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Weekday};
use chrono_tz::America::New_York;

//  full day market holidays in year, month, day
const HOLIDAYS: &[i32] = &[
    20260101, 20260119, 20260216, 20260403, 20260525, 20260619, 20260703, 20260907, 20261126, 20261225,
    20270101, 20270118, 20270215, 20270326, 20270531, 20270618, 20270705, 20270906, 20271125, 20271224,
];

//  days when the market closes at 1300 hours
const EARLY_CLOSES: &[i32] = &[20261127, 20261224, 20271126];

fn ymd(day: NaiveDate) -> i32 {
    day.year() * 10000 + (day.month() * 100 + day.day()) as i32
}

pub fn new_york(t: Ns) -> DateTime<chrono_tz::Tz> {
    New_York.timestamp_nanos(t)
}

fn is_trading_day(day: NaiveDate) -> bool {
    !matches!(day.weekday(), Weekday::Sat | Weekday::Sun) && !HOLIDAYS.contains(&ymd(day))
}

fn at(day: NaiveDate, hour: u32, minute: u32) -> Ns {
    let local = day.and_hms_opt(hour, minute, 0).expect("valid time");
    New_York
        .from_local_datetime(&local)
        .unwrap()
        .timestamp_nanos_opt()
        .expect("in range")
}

fn open_of(day: NaiveDate) -> Ns {
    at(day, 9, 30)
}

pub fn open_today(t: Ns) -> Ns {
    open_of(new_york(t).date_naive())
}

fn close_of(day: NaiveDate) -> Ns {
    at(day, if EARLY_CLOSES.contains(&ymd(day)) { 13 } else { 16 }, 0)
}

pub fn session(t: Ns) -> Session {
    let day = new_york(t).date_naive();
    if !is_trading_day(day) || t < at(day, 4, 0) {
        Session::Closed
    } else if t < open_of(day) {
        Session::Pre
    } else if t < close_of(day) {
        Session::Open
    } else if t < close_of(day) + 4 * 3600 * 1_000_000_000 {
        Session::Post
    } else {
        Session::Closed
    }
}

//  the first trading day on or after the given day
fn trading_day_from(mut day: NaiveDate) -> NaiveDate {
    while !is_trading_day(day) {
        day += Duration::days(1);
    }
    day
}

//  the next regular session open after t
pub fn next_open(t: Ns) -> Ns {
    let today = trading_day_from(new_york(t).date_naive());
    if open_of(today) > t {
        return open_of(today);
    }
    open_of(trading_day_from(today + Duration::days(1)))
}

//  the next regular session close after t
pub fn next_close(t: Ns) -> Ns {
    let today = trading_day_from(new_york(t).date_naive());
    if close_of(today) > t {
        return close_of(today);
    }
    close_of(trading_day_from(today + Duration::days(1)))
}

//  when the proceeds of a sale as t settles
pub fn settles(t: Ns) -> Ns {
    open_of(trading_day_from(
        new_york(t).date_naive() + Duration::days(1),
    ))
}
