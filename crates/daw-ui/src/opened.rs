//! Projets ouverts depuis le Finder. macOS ne les passe pas en argument : il envoie un
//! « événement Apple », au lancement comme à une application déjà ouverte.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};

use eframe::egui::Context;
use objc2::rc::Retained;
use objc2::{AnyThread, define_class, msg_send, sel};
use objc2_app_kit::NSApplicationWillFinishLaunchingNotification;
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSObject,
};

/// Classe et genre de l'événement « ouvrir des documents », et sa liste de fichiers.
const CORE_EVENTS: u32 = u32::from_be_bytes(*b"aevt");
const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

/// Événements reçus sur le thread principal, relevés à chaque image.
static FILES: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
static CONTEXT: OnceLock<Context> = OnceLock::new();

define_class!(
    // SAFETY: `NSObject` n'impose rien à ses sous-classes, et `Receiver` n'a pas de `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "RustudioOpenReceiver"]
    struct Receiver;

    impl Receiver {
        /// Avant ce moment, AppKit poserait son propre récepteur par-dessus le nôtre ;
        /// après, il aurait déjà traité le projet du double-clic.
        #[unsafe(method(willFinishLaunching:))]
        fn will_finish_launching(&self, _notification: &NSNotification) {
            let manager = NSAppleEventManager::sharedAppleEventManager();
            // SAFETY: `open:reply:` a la signature d'un récepteur, et `self` n'est jamais
            // libéré.
            unsafe {
                let _: () = msg_send![
                    &manager,
                    setEventHandler: self,
                    andSelector: sel!(open:reply:),
                    forEventClass: CORE_EVENTS,
                    andEventID: OPEN_DOCUMENTS,
                ];
            }
        }

        #[unsafe(method(open:reply:))]
        fn open(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            // SAFETY: cette méthode rend un descripteur, ou rien.
            let list: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT_OBJECT] };
            let Some(list) = list else {
                return;
            };
            let items = (1..=list.numberOfItems()).filter_map(|index| list.descriptorAtIndex(index));
            let files = items.filter_map(|item| item.fileURLValue()?.to_file_path());
            lock().extend(files);
            if let Some(ctx) = CONTEXT.get() {
                ctx.request_repaint();
            }
        }
    }
);

fn lock() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// À appeler avant la boucle de l'interface.
pub fn listen() {
    // SAFETY: `init` de `NSObject` a cette signature.
    let receiver: Retained<Receiver> = unsafe { msg_send![Receiver::alloc(), init] };
    let center = NSNotificationCenter::defaultCenter();
    // SAFETY: `willFinishLaunching:` a la signature d'un observateur.
    unsafe {
        center.addObserver_selector_name_object(
            &receiver,
            sel!(willFinishLaunching:),
            Some(NSApplicationWillFinishLaunchingNotification),
            None,
        );
    }
    // Ni le centre ni le gestionnaire ne le retiennent : il vit autant que le programme.
    std::mem::forget(receiver);
}

/// Fichiers à ouvrir depuis le dernier appel. `ctx` sera réveillé par les suivants.
pub fn take(ctx: &Context) -> Vec<PathBuf> {
    CONTEXT.get_or_init(|| ctx.clone());
    std::mem::take(&mut lock())
}
