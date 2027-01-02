//! Real play and pause. The media key only toggles, so "pausa" would start the music when nothing plays. Windows knows
//! the players that show up next to the volume, and what each of them is doing.

use std::sync::mpsc::channel;
use std::time::Duration;

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Player, GlobalSystemMediaTransportControlsSessionManager as Manager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_MEDIA_PLAY_PAUSE;

use crate::{HandsError, Result, com, input};

/// An answer takes 2 ms, and 16 ms the first time.
const TIMEOUT: Duration = Duration::from_millis(1_500);

/// Without an answer from Windows there are no players.
#[derive(Default)]
struct Seen {
    players: Vec<(Player, Status)>,
    /// The one Windows takes for the one in use.
    current: Option<Player>,
    /// Stays until the players have answered.
    _manager: Option<Manager>,
}

#[derive(Debug, PartialEq, Eq)]
enum Choice<P> {
    Ask(Vec<P>),
    /// It is as asked already.
    Leave,
    /// Nothing we know of plays, so a toggle can only start it.
    Key,
    /// Nobody knows what plays, so a toggle could start what was to stop.
    Refuse,
}

fn choose<P: Clone>(play: bool, players: &[(P, Status)], current: Option<P>) -> Choice<P> {
    let playing: Vec<P> =
        players.iter().filter(|(_, status)| matches!(*status, Status::Playing | Status::Changing)).map(|(player, _)| player.clone()).collect();
    match (play, playing.is_empty()) {
        (true, false) => Choice::Leave,
        (true, true) => current.map_or(Choice::Key, |player| Choice::Ask(vec![player])),
        (false, false) => Choice::Ask(playing),
        (false, true) if players.is_empty() => Choice::Refuse,
        (false, true) => Choice::Leave,
    }
}

/// Runs `work` on a thread of its own: the calls go to other processes, and one that hangs must not hold us up.
fn bounded<T: Send + 'static>(work: impl FnOnce() -> windows::core::Result<T> + Send + 'static) -> Option<T> {
    let (sender, receiver) = channel();
    let _ = std::thread::Builder::new().name("lowfly-media".into()).spawn(move || {
        com::keep_mta();
        sender.send(work())
    });
    receiver.recv_timeout(TIMEOUT).ok()?.ok()
}

/// Commands nothing, so a look that answers too late does no harm.
fn look() -> windows::core::Result<Seen> {
    let manager = Manager::RequestAsync()?.join()?;
    let doing = |player: &Player| player.GetPlaybackInfo()?.PlaybackStatus();
    let players = manager.GetSessions()?.into_iter().filter_map(|player| doing(&player).ok().map(|status| (player, status))).collect();
    Ok(Seen { players, current: manager.GetCurrentSession().ok(), _manager: Some(manager) })
}

/// Whether all of them agreed.
fn ask(play: bool, players: &[Player]) -> windows::core::Result<bool> {
    // All at once: one that hangs must not keep the others playing.
    let answers: Vec<_> = players.iter().map(|player| if play { player.TryPlayAsync() } else { player.TryPauseAsync() }).collect();
    answers.into_iter().try_fold(true, |all, answer| Ok(answer?.join()? && all))
}

/// Plays or pauses, and says what came of it in a few pt-BR words.
pub(crate) fn set_playing(play: bool) -> Result<String> {
    let seen = bounded(look).unwrap_or_default();
    let press_key = || {
        input::tap_key(VK_MEDIA_PLAY_PAUSE).map(|()| "apertei a tecla de tocar, sem saber se algum player respondeu".into())
    };
    match choose(play, &seen.players, seen.current.clone()) {
        Choice::Leave => Ok(if play { "já estava tocando" } else { "nada estava tocando" }.into()),
        Choice::Key => press_key(),
        Choice::Refuse => Err(HandsError::Os(
            "Não sei se algo está tocando, e a tecla de pausa poderia começar a música. Pause no próprio player.".into(),
        )),
        Choice::Ask(players) => match bounded(move || ask(play, &players)) {
            Some(true) => Ok(if play { "tocando" } else { "pausado" }.into()),
            Some(false) if play => press_key(),
            _ => Err(HandsError::Os("O player não obedeceu. Use os botões dele.".into())),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn pause_stops_all_that_plays_and_starts_nothing() {
        let pause = |players: &[(&'static str, Status)]| choose(false, players, players.first().map(|(name, _)| *name));
        let playing = [("spotify", Status::Paused), ("chrome", Status::Playing), ("loading", Status::Changing), ("edge", Status::Playing)];
        assert_eq!(pause(&playing), Choice::Ask(vec!["chrome", "loading", "edge"]));
        assert_eq!(pause(&[("spotify", Status::Paused), ("chrome", Status::Stopped)]), Choice::Leave);
        assert_eq!(pause(&[]), Choice::Refuse, "the key could start the music");
    }

    #[test]
    fn play_resumes_the_current_player_unless_something_plays() {
        let play = |chrome: Status| choose(true, &[("chrome", chrome), ("spotify", Status::Paused)], Some("spotify"));
        assert_eq!(play(Status::Paused), Choice::Ask(vec!["spotify"]));
        assert_eq!(play(Status::Playing), Choice::Leave);
        assert_eq!(choose(true, &[], None::<&str>), Choice::Key, "nothing known plays, so a toggle can only start it");
    }

    #[test]
    fn a_player_that_hangs_holds_nobody_up() {
        let start = Instant::now();
        let hung = bounded(|| {
            std::thread::sleep(TIMEOUT * 4);
            Ok(())
        });
        assert!(hung.is_none() && start.elapsed() < TIMEOUT * 2, "{:?}", start.elapsed());
        assert_eq!(bounded(|| Ok("next")), Some("next"));
    }

    /// Windows lets go of an apartment nobody used for 30 s, and with it of the DLL behind the players.
    #[test]
    #[ignore = "takes 35 s and reads the real players of this computer"]
    fn players_can_be_read_again_after_a_while() {
        for wait in [0, 35] {
            std::thread::sleep(Duration::from_secs(wait));
            let start = Instant::now();
            let seen = bounded(look).expect("an answer from Windows");
            let doing: Vec<i32> = seen.players.iter().map(|(_, status)| status.0).collect();
            println!("{} players, doing {doing:?}, a current one: {}, in {:?}", doing.len(), seen.current.is_some(), start.elapsed());
        }
    }
}
