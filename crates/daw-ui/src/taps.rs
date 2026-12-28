//! Tempo battu à la main : la moyenne des derniers coups.

/// Au-delà, le coup suivant commence une nouvelle série. Le tempo le plus lent y tient.
const PAUSE: f64 = 3.0;
/// Deux coups plus rapprochés n'en font qu'un.
const BOUNCE: f64 = 0.12;
/// Temps d'attente après un coup avant de tenir le tempo pour réglé.
const REST: f64 = 1.0;
/// Coups pris en compte : assez pour lisser, assez peu pour suivre un changement.
const KEPT: usize = 9;

#[derive(Default)]
pub struct Taps {
    /// Instants des derniers coups, en secondes.
    times: Vec<f64>,
    /// Changement de tempo réglé par cette série, en noires.
    place: f64,
}

impl Taps {
    /// Un coup à l'instant `now`. Renvoie les temps par minute, dès le deuxième, et la
    /// place du tempo à régler : celle du premier coup, même si la lecture avance.
    pub fn tap(&mut self, now: f64, place: f64) -> Option<(f64, f64)> {
        let since = self.times.last().map(|last| now - last);
        if since.is_some_and(|since| (0.0..BOUNCE).contains(&since)) {
            return None;
        }
        if since.is_none_or(|since| !(0.0..=PAUSE).contains(&since)) {
            self.times.clear();
            self.place = place;
        }
        self.times.push(now);
        if self.times.len() > KEPT {
            self.times.remove(0);
        }
        let beats = self.times.len() as f64 - 1.0;
        (beats > 0.0).then(|| (beats * 60.0 / (now - self.times[0]), self.place))
    }

    /// Vrai tant que d'autres coups peuvent suivre.
    pub fn is_running(&self, now: f64) -> bool {
        self.times.len() > 1 && self.times.last().is_some_and(|last| now - last < REST)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tempo_is_the_average_of_the_last_taps() {
        let mut taps = Taps::default();
        assert_eq!(taps.tap(10.0, 4.0), None);
        // À 120, avec la main qui tremble. La lecture a passé un autre changement.
        let mut found = 0.0;
        for beat in 1..=20 {
            let late = if beat % 2 == 0 { 0.012 } else { -0.012 };
            let tapped = taps.tap(10.0 + f64::from(beat) * 0.5 + late, 8.0);
            let (tempo, place) = tapped.unwrap();
            assert_eq!(place, 4.0);
            found = tempo;
        }
        assert!((found - 120.0).abs() < 1.0, "{found}");
        assert!(taps.is_running(20.5) && !taps.is_running(21.5));
        // Un autre morceau, après une pause.
        assert_eq!(taps.tap(30.0, 8.0), None);
        assert_eq!(taps.tap(30.05, 8.0), None, "rebond");
        let (tempo, place) = taps.tap(31.0, 8.0).unwrap();
        assert!((tempo - 60.0).abs() < 1.0e-9 && place == 8.0);
    }
}
