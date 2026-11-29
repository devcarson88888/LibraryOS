use crate::arch::x86_64;

const CMOS_ADDRESS: u16 = 0x70;
const CMOS_DATA: u16 = 0x71;
const STATUS_A: u8 = 0x0a;
const STATUS_B: u8 = 0x0b;
const UPDATE_IN_PROGRESS: u8 = 0x80;
const BINARY_MODE: u8 = 0x04;
const HOUR_24: u8 = 0x02;
const PM_BIT: u8 = 0x80;
const UPDATE_WAIT_LIMIT: usize = 100_000;
const READ_ATTEMPTS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

pub fn read() -> Option<DateTime> {
    let status_b = read_register(STATUS_B);
    for _ in 0..READ_ATTEMPTS {
        if !wait_for_update() {
            return None;
        }
        let first = read_raw();
        if !wait_for_update() {
            return None;
        }
        let second = read_raw();
        if first == second {
            return decode(first, status_b);
        }
    }
    None
}

fn wait_for_update() -> bool {
    for _ in 0..UPDATE_WAIT_LIMIT {
        if read_register(STATUS_A) & UPDATE_IN_PROGRESS == 0 {
            return true;
        }
        unsafe { x86_64::pause() };
    }
    false
}

fn read_raw() -> [u8; 6] {
    [
        read_register(0x00),
        read_register(0x02),
        read_register(0x04),
        read_register(0x07),
        read_register(0x08),
        read_register(0x09),
    ]
}

fn read_register(register: u8) -> u8 {
    unsafe {
        x86_64::outb(CMOS_ADDRESS, register | 0x80);
        x86_64::inb(CMOS_DATA)
    }
}

fn decode(raw: [u8; 6], status_b: u8) -> Option<DateTime> {
    let binary = status_b & BINARY_MODE != 0;
    let convert = |value: u8| {
        if binary {
            u16::from(value)
        } else {
            u16::from((value >> 4) * 10 + (value & 0x0f))
        }
    };
    let second = convert(raw[0]);
    let minute = convert(raw[1]);
    let mut hour = convert(raw[2] & 0x7f);
    if status_b & HOUR_24 == 0 {
        let pm = raw[2] & PM_BIT != 0;
        hour %= 12;
        if pm {
            hour += 12;
        }
    }
    let day = convert(raw[3]);
    let month = convert(raw[4]);
    let year = 2000 + convert(raw[5]);
    if second >= 60
        || minute >= 60
        || hour >= 24
        || month == 0
        || month > 12
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    Some(DateTime {
        year,
        month: month as u8,
        day: day as u8,
        hour: hour as u8,
        minute: minute as u8,
        second: second as u8,
    })
}

fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{days_in_month, decode, DateTime, BINARY_MODE, HOUR_24, PM_BIT};

    #[test]
    fn bcd_date_time_is_decoded() {
        assert_eq!(
            decode([0x45, 0x59, 0x23, 0x29, 0x11, 0x26], HOUR_24),
            Some(DateTime {
                year: 2026,
                month: 11,
                day: 29,
                hour: 23,
                minute: 59,
                second: 45,
            })
        );
    }

    #[test]
    fn twelve_and_twenty_four_hour_modes_are_decoded() {
        assert_eq!(decode([0, 0, 0x12, 1, 1, 0x26], 0).unwrap().hour, 0);
        assert_eq!(
            decode([0, 0, 0x12 | PM_BIT, 1, 1, 0x26], 0).unwrap().hour,
            12
        );
        assert_eq!(
            decode([0, 0, 23, 1, 1, 0x26], BINARY_MODE | HOUR_24)
                .unwrap()
                .hour,
            23
        );
    }

    #[test]
    fn invalid_calendar_values_are_rejected() {
        assert!(decode([0x60, 0, 0, 1, 1, 0x26], HOUR_24).is_none());
        assert!(decode([0, 0, 0, 0x31, 0x02, 0x26], HOUR_24).is_none());
        assert!(decode([0, 0, 0, 0x29, 0x02, 0x24], HOUR_24).is_some());
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(1900, 2), 28);
    }
}
