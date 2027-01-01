//! Sorties d'un instrument en plus de la principale, envoyées chacune dans un bus.

use crate::dsp::Smoother;
use crate::effects::Delay;
use crate::engine::{INTERNAL_BLOCK, MAX_BUSES};
use crate::plugin::{MAX_PLUGIN_LATENCY, Plugin, is_audible};
use crate::track::Mix;

/// Anticipation des compresseurs, au plus : 5 ms à plus de 192 kHz.
const MAX_LOOKAHEAD: usize = 1_024;

struct Line {
    output: usize,
    bus: usize,
    /// Une sortie séparée évite les effets de la piste : elle attend autant qu'eux.
    delay: Delay,
    left: [f32; INTERNAL_BLOCK],
    right: [f32; INTERNAL_BLOCK],
    /// Un son calculé attend d'être ajouté au bus.
    ready: bool,
}

/// Chemins des sorties séparées d'une piste. Alloué par l'interface. Une sortie sans
/// chemin se mêle à la sortie principale.
pub struct SideOutputs {
    lines: Vec<Line>,
}

impl std::fmt::Debug for SideOutputs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let routes = self.lines.iter().map(|line| (line.output, line.bus));
        f.debug_list().entries(routes).finish()
    }
}

impl SideOutputs {
    /// `routes` : rang de la sortie, sans compter la principale, et bus qui la reçoit.
    pub fn new(routes: impl IntoIterator<Item = (usize, usize)>) -> Self {
        let line = |(output, bus)| Line {
            output,
            bus,
            delay: Delay::new(MAX_PLUGIN_LATENCY + MAX_LOOKAHEAD),
            left: [0.0; INTERNAL_BLOCK],
            right: [0.0; INTERNAL_BLOCK],
            ready: false,
        };
        Self {
            lines: routes.into_iter().map(line).collect(),
        }
    }

    /// Oublie le passé.
    pub(crate) fn set_latency(&mut self, frames: usize) {
        for line in &mut self.lines {
            line.delay.set_length(frames);
        }
    }

    fn line(&mut self, output: usize) -> Option<&mut Line> {
        let mut lines = self.lines.iter_mut();
        lines.find(|line| line.output == output && line.bus < MAX_BUSES)
    }

    /// Ajoute aux bus ce que `distribute` a préparé, au niveau `level`. Renvoie faux s'il
    /// n'y avait rien.
    pub(crate) fn mix(&mut self, frames: usize, level: &mut Smoother, buses: &mut [Mix]) -> bool {
        let start = level.clone();
        let mut mixed = false;
        for line in self.lines.iter_mut().filter(|line| line.ready) {
            line.ready = false;
            mixed = true;
            // Toutes les sorties suivent la même rampe.
            *level = start.clone();
            buses[line.bus].add(&line.left[..frames], &line.right[..frames], level);
        }
        mixed
    }
}

/// Répartit les sorties supplémentaires du bloc que `plugin` vient de traiter : dans
/// `side`, pour leur bus, ou dans `left` et `right`. Renvoie vrai si un son part
/// vers un bus. Temps réel.
pub(crate) fn distribute(
    plugin: &dyn Plugin,
    mut side: Option<&mut SideOutputs>,
    left: &mut [f32],
    right: &mut [f32],
) -> bool {
    let frames = left.len();
    let mut sounding = false;
    for output in 0..plugin.extra_outputs() {
        let [out_left, out_right] = plugin.extra_output(output);
        let (out_left, out_right) = (&out_left[..frames], &out_right[..frames]);
        let Some(line) = side.as_mut().and_then(|side| side.line(output)) else {
            let mixed = left.iter_mut().zip(right.iter_mut());
            for ((left, right), (out_left, out_right)) in mixed.zip(out_left.iter().zip(out_right))
            {
                *left += out_left;
                *right += out_right;
            }
            continue;
        };
        let (late_left, late_right) = (&mut line.left[..frames], &mut line.right[..frames]);
        late_left.copy_from_slice(out_left);
        late_right.copy_from_slice(out_right);
        line.delay.process(late_left, late_right);
        sounding |= is_audible(late_left, late_right);
        line.ready = true;
    }
    sounding
}
