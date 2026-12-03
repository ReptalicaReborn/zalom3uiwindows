//! Windows Hello (face, fingerprint, or the Windows PIN) for unlocking Zalỏ's app lock, through
//! `Windows.Security.Credentials.UI.UserConsentVerifier`. The prompt is parented to the app window
//! (`IUserConsentVerifierInterop`), as Win32 apps must, so it appears over Zalỏ.
//!
//! Both calls block until Windows answers (the prompt waits for the user): run them off the UI
//! thread.

/// Whether Windows Hello can verify the user on this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HelloAvailability {
    Available,
    /// The PC supports it, but no face, fingerprint or Windows PIN is set up (or policy blocks it).
    NotSetUp,
    /// No Windows Hello here (no device, or not Windows).
    Unsupported,
}

/// How a Windows Hello prompt ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloOutcome {
    Verified,
    /// The user closed the prompt.
    Canceled,
    /// Windows Hello couldn't verify (not set up, busy, too many attempts, …), with a reason to show.
    Failed(String),
}

#[cfg(windows)]
mod imp {
    use super::{HelloAvailability, HelloOutcome};
    use windows::core::{factory, HSTRING};
    use windows::Security::Credentials::UI::{
        UserConsentVerificationResult as Result_, UserConsentVerifier,
        UserConsentVerifierAvailability as Availability,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::IUserConsentVerifierInterop;
    use windows_future::IAsyncOperation;

    /// Only a definite "not set up" / "no device" answer counts against Hello: with Hello as the only
    /// way into the app lock, those open the app, so a busy device or a failed check must not. The
    /// prompt itself reports those.
    pub fn availability() -> HelloAvailability {
        let answer = UserConsentVerifier::CheckAvailabilityAsync().and_then(|op| op.join());
        match answer {
            Ok(Availability::Available | Availability::DeviceBusy) => HelloAvailability::Available,
            Ok(Availability::NotConfiguredForUser | Availability::DisabledByPolicy) => HelloAvailability::NotSetUp,
            Ok(Availability::DeviceNotPresent) => HelloAvailability::Unsupported,
            Ok(other) => {
                tracing::warn!("Windows Hello availability: unexpected answer {other:?}");
                HelloAvailability::Available
            }
            Err(err) => {
                tracing::warn!("Windows Hello availability check failed: {err}");
                HelloAvailability::Available
            }
        }
    }

    pub fn verify(hwnd: isize, message: &str) -> HelloOutcome {
        let run = || -> windows::core::Result<Result_> {
            let interop: IUserConsentVerifierInterop =
                factory::<UserConsentVerifier, IUserConsentVerifierInterop>()?;
            // SAFETY: `hwnd` is the app's live top-level window; the call only reads it to parent the
            // prompt and returns an async operation that owns its own references.
            let op: IAsyncOperation<Result_> = unsafe {
                interop.RequestVerificationForWindowAsync(HWND(hwnd as *mut _), &HSTRING::from(message))?
            };
            op.join()
        };
        match run() {
            Ok(Result_::Verified) => HelloOutcome::Verified,
            Ok(Result_::Canceled) => HelloOutcome::Canceled,
            Ok(Result_::DeviceNotPresent) => HelloOutcome::Failed("No Windows Hello device found.".into()),
            Ok(Result_::NotConfiguredForUser) => {
                HelloOutcome::Failed("Windows Hello isn't set up for this Windows account.".into())
            }
            Ok(Result_::DisabledByPolicy) => HelloOutcome::Failed("Windows Hello is turned off by policy.".into()),
            Ok(Result_::DeviceBusy) => HelloOutcome::Failed("Windows Hello is busy. Try again.".into()),
            Ok(_) => HelloOutcome::Failed("Windows Hello couldn't verify you. Try again.".into()),
            Err(err) => {
                tracing::warn!("Windows Hello prompt failed: {err}");
                HelloOutcome::Failed("Windows Hello couldn't start. Try again.".into())
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{HelloAvailability, HelloOutcome};

    pub fn availability() -> HelloAvailability {
        HelloAvailability::Unsupported
    }

    pub fn verify(_hwnd: isize, _message: &str) -> HelloOutcome {
        HelloOutcome::Failed("Windows Hello is only available on Windows.".into())
    }
}

/// Asks Windows whether Hello can be used. Blocks briefly.
pub fn availability() -> HelloAvailability {
    imp::availability()
}

/// Shows the Windows Hello prompt over the window `hwnd` with `message`, and waits for the answer.
pub fn verify(hwnd: isize, message: &str) -> HelloOutcome {
    imp::verify(hwnd, message)
}

#[cfg(test)]
mod tests {
    /// Asks this PC (no prompt is shown). Run with
    /// `cargo test --lib windows_hello -- --ignored --nocapture`.
    #[test]
    #[ignore = "queries the real Windows Hello service"]
    fn reports_availability_on_this_pc() {
        println!("Windows Hello: {:?}", super::availability());
    }
}
