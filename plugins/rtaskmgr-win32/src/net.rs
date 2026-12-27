//! Сеть по процессам: ETW-сессия провайдера Microsoft-Windows-Kernel-Network.
//! Запускать сессию можно только с правами администратора; без них модуль не используется.
use crate::etw::{self, Provider, Session};
use std::{collections::HashMap, sync::Mutex};
use windows_sys::{core::GUID, Win32::System::Diagnostics::Etw::EVENT_RECORD};

const KERNEL_NETWORK: GUID = GUID::from_u128(0x7DD42A49_5329_4832_8DFD_43D979153A88);

/// pid -> (принято, отправлено) байт с прошлого `drain`.
static TOTALS: Mutex<Option<HashMap<u32, (u64, u64)>>> = Mutex::new(None);

/// Событие «отправлено/получено»: первые два поля данных — PID и размер.
unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let r = unsafe { &*rec };
    if !etw::same(&r.EventHeader.ProviderId, &KERNEL_NETWORK) || r.UserDataLength < 8 || r.UserData.is_null() {
        return;
    }
    let received = match r.EventHeader.EventDescriptor.Id {
        10 | 26 | 42 | 58 => false, // TCP/UDP отправка, IPv4/IPv6
        11 | 27 | 43 | 59 => true,  // получение
        _ => return,
    };
    let d = unsafe { std::slice::from_raw_parts(r.UserData as *const u8, 8) };
    let pid = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    let size = u32::from_le_bytes([d[4], d[5], d[6], d[7]]) as u64;
    if let Ok(mut g) = TOTALS.lock() {
        let e = g.get_or_insert_with(HashMap::new).entry(pid).or_insert((0, 0));
        if received { e.0 += size } else { e.1 += size }
    }
}

/// Запускает сессию и поток-потребитель. None — не хватило прав или ETW недоступен.
pub fn start() -> Option<Session> {
    etw::start("RTaskMgrNet", &[Provider { id: KERNEL_NETWORK, keywords: u64::MAX, events: &[] }], on_event)
}

pub fn stop(s: Session) {
    etw::stop(s);
}

/// Забирает накопленные байты по процессам (и обнуляет счётчики).
pub fn drain() -> HashMap<u32, (u64, u64)> {
    TOTALS.lock().ok().and_then(|mut g| g.take()).unwrap_or_default()
}
