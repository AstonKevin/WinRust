//! Расчёт по временам кадров, без вызовов Windows. Время — в сотнях наносекунд (FILETIME).

#[derive(Debug, PartialEq)]
pub struct Summary {
    pub fps: f64,
    /// FPS на 1% самых медленных кадров.
    pub low1: f64,
    pub stutters: usize,
    pub secs: f64,
}

/// Меньше — не замер: 1% от ста кадров это один кадр.
const MIN_FRAMES: usize = 100;
/// Рывок: кадр во столько раз дольше медианы предыдущих `AROUND`...
const STUTTER: f64 = 2.5;
const AROUND: usize = 30;
/// ...и не короче этого: на 300 FPS скачок с 3 до 8 мс глазом не виден.
const STUTTER_MS: f64 = 15.0;

/// Длительности кадров (мс) процесса `pid`, пока его окно было впереди. `front` — смены переднего окна (время, pid).
/// Кадр, во время которого переключались в другое окно, не считается.
pub fn durations(times: &mut [i64], front: &[(i64, u32)], pid: u32) -> Vec<f64> {
    times.sort_unstable(); // события разных ядер могут прийти вперемешку
    let span = |t: i64| front.partition_point(|f| f.0 <= t).checked_sub(1).filter(|&i| front[i].1 == pid);
    times.windows(2).filter(|w| span(w[0]).is_some() && span(w[0]) == span(w[1])).map(|w| (w[1] - w[0]) as f64 / 10_000.0).collect()
}

fn stutters(ms: &[f64]) -> usize {
    (10..ms.len())
        .filter(|&i| ms[i] >= STUTTER_MS && {
            let mut near = ms[i.saturating_sub(AROUND)..i].to_vec();
            near.sort_unstable_by(f64::total_cmp);
            ms[i] > near[near.len() / 2] * STUTTER
        })
        .count()
}

pub fn summary(ms: &[f64]) -> Option<Summary> {
    if ms.len() < MIN_FRAMES {
        return None;
    }
    let fps = |v: &[f64]| v.len() as f64 * 1000.0 / v.iter().sum::<f64>().max(0.001);
    let mut slow = ms.to_vec();
    slow.sort_unstable_by(|a, b| b.total_cmp(a));
    slow.truncate(ms.len() / 100);
    Some(Summary { fps: fps(ms), low1: fps(&slow), stutters: stutters(ms), secs: ms.iter().sum::<f64>() / 1000.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_frames_with_two_hitches() {
        let mut ms = vec![10.0; 1000];
        assert_eq!(summary(&ms), Some(Summary { fps: 100.0, low1: 100.0, stutters: 0, secs: 10.0 }));
        ms[300] = 100.0;
        ms[700] = 50.0;
        let s = summary(&ms).unwrap();
        assert_eq!(s.stutters, 2);
        assert!((s.fps - 1000.0 / 10.13).abs() < 0.01, "{s:?}");
        assert!((s.low1 - 10_000.0 / 230.0).abs() < 0.01, "10 худших кадров: 100 + 50 + 8 по 10 мс, {s:?}");
        assert_eq!(summary(&ms[..99]), None);
    }

    #[test]
    fn slowdown_is_not_a_stutter() {
        let ms: Vec<f64> = [vec![3.0; 200], vec![8.0; 200], vec![16.0; 200]].concat(); // тяжёлая сцена: FPS просто ниже
        assert_eq!(summary(&ms).unwrap().stutters, 0);
    }

    #[test]
    fn only_frames_in_front_count() {
        let t = |ms: i64| ms * 10_000;
        let front = [(t(0), 7), (t(50), 9), (t(500), 7)];
        let mut times: Vec<i64> = [20, 10, 30, 40, 60, 490, 510, 530].map(t).into(); // 60 и 490 — игра в фоне
        assert_eq!(durations(&mut times, &front, 7), [10.0, 10.0, 10.0, 20.0]);
        assert_eq!(durations(&mut times, &front, 9), [430.0]);
        assert!(durations(&mut times, &[], 7).is_empty());
    }
}
