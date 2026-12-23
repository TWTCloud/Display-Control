// SPDX-License-Identifier: AGPL-3.0-only

use askama::Template;

use crate::storage::accounts::MIN_EMAIL_MODE_PASSWORD;

use super::ui::{AccessCopy, Locale, Page, ProviderButton, Screen};

pub struct AccountFields<'a> {
    pub csrf: &'a str,
    pub password_managed: bool,
    pub config_managed: bool,
    pub totp: TotpState<'a>,
    pub password_changed: bool,
    pub failure: Option<AccountFailure<'a>>,
    pub identity: Option<IdentityFields>,
}

pub struct IdentityFields {
    pub provider: Option<String>,
    pub can_confirm: bool,
    pub confirmed: bool,
    pub local_enabled: bool,
    pub proxy_enabled: bool,
    pub providers: Vec<ProviderButton>,
    pub public_origin: Option<String>,
}

/// What the session may change, and whether the form must prove the identity again.
pub struct Permissions {
    pub require_local_proof: bool,
    pub can_submit_change: bool,
    pub can_start_totp: bool,
}

impl Permissions {
    pub fn new(identity: Option<&IdentityFields>) -> Self {
        let external = identity.is_some_and(|identity| identity.provider.is_some());
        let confirmed = identity.is_some_and(|identity| identity.confirmed);
        let local_enabled = identity.is_none_or(|identity| identity.local_enabled);
        Self {
            require_local_proof: !confirmed,
            can_submit_change: local_enabled || confirmed,
            can_start_totp: !external || confirmed,
        }
    }
}

#[derive(Clone, Copy)]
pub enum TotpState<'a> {
    Disabled,
    Pending {
        secret: &'a str,
        qr_data_uri: &'a str,
    },
    Enabled {
        remaining: i64,
        disclosure: RecoveryDisclosure<'a>,
    },
}

#[derive(Clone, Copy)]
pub enum RecoveryDisclosure<'a> {
    None,
    Expired,
    Codes(&'a [String]),
}

#[derive(Clone, Copy)]
pub enum AccountFailure<'a> {
    TotpCode,
    TotpCredentials,
    RecoveryCredentials,
    CurrentPassword,
    InvalidPassword(&'a str),
    DeleteCredentials,
    IdentityProof,
    StaleSetup,
}

impl<'a> AccountFailure<'a> {
    pub fn code(self) -> &'static str {
        match self {
            Self::TotpCode => "incorrect_code",
            Self::TotpCredentials | Self::RecoveryCredentials | Self::DeleteCredentials => {
                "incorrect_credentials"
            }
            Self::CurrentPassword => "incorrect_password",
            Self::InvalidPassword(_) => "invalid_password",
            Self::IdentityProof => "identity_proof_required",
            Self::StaleSetup => "setup_expired",
        }
    }

    pub fn text(self, locale: Locale) -> &'a str {
        let copy = account_copy(locale);
        match self {
            Self::TotpCode => copy.totp.wrong_code,
            Self::TotpCredentials | Self::RecoveryCredentials | Self::DeleteCredentials => {
                copy.wrong_credentials
            }
            Self::CurrentPassword => copy.change.wrong_current,
            Self::InvalidPassword(failure) => translated_password_problem(locale, failure),
            Self::IdentityProof => locale.text(
                "Confirmez votre identité avant de continuer.",
                "Confirm your identity to continue.",
            ),
            Self::StaleSetup => locale.text(
                "Cette activation n’est plus valable. Recommencez.",
                "This setup is no longer valid. Start again.",
            ),
        }
    }
}

/// The outcome of a change, in the words of the page.
#[derive(Clone, Copy)]
pub enum AccountChange {
    PasswordChanged,
    TotpDisabled,
    RecoveryCodes,
    RecoveryCodesExpired,
}

impl AccountChange {
    pub fn text(self, locale: Locale) -> &'static str {
        let copy = account_copy(locale);
        match self {
            Self::PasswordChanged => copy.change.changed,
            Self::TotpDisabled => copy.access.intro,
            Self::RecoveryCodes => copy.recovery.show,
            Self::RecoveryCodesExpired => copy.recovery.expired,
        }
    }
}

struct AccountCopy {
    access: AccessCopy,
    back: &'static str,
    sign_out: &'static str,
    password: &'static str,
    factor_code: &'static str,
    wrong_credentials: &'static str,
    totp: TotpCopy,
    recovery: RecoveryCopy,
    change: PasswordCopy,
    delete: DeleteCopy,
}

struct TotpCopy {
    enabled_intro: &'static str,
    enabled_status: &'static str,
    pending_status: &'static str,
    disabled_status: &'static str,
    enabled_note: &'static str,
    pending_note: &'static str,
    disabled_note: &'static str,
    qr_alt: &'static str,
    key: &'static str,
    app_code: &'static str,
    enable: &'static str,
    start: &'static str,
    disable: &'static str,
    wrong_code: &'static str,
}

struct RecoveryCopy {
    title: &'static str,
    show: &'static str,
    expired: &'static str,
    note: &'static str,
    regenerate: &'static str,
}

struct PasswordCopy {
    managed: &'static str,
    changed: &'static str,
    note: &'static str,
    current: &'static str,
    confirm: &'static str,
    submit: &'static str,
    wrong_current: &'static str,
}

struct DeleteCopy {
    managed_title: &'static str,
    managed: &'static str,
    title: &'static str,
    note: &'static str,
    confirm: &'static str,
}

const FRENCH: AccountCopy = AccountCopy {
    access: AccessCopy {
        title: "Compte",
        eyebrow: "Compte",
        headline_top: "Sécurité",
        headline_bottom: "du compte.",
        intro: "Le second facteur est désactivé.",
        card_title: "Second facteur (TOTP)",
        submit: "",
        status: "",
    },
    back: "← Retour aux écrans",
    sign_out: "Déconnexion",
    password: "Mot de passe",
    factor_code: "Code de l’application ou code de secours",
    wrong_credentials: "Mot de passe ou code incorrect.",
    totp: TotpCopy {
        enabled_intro: "Le second facteur est activé.",
        enabled_status: "Activé",
        pending_status: "En cours d’activation",
        disabled_status: "Désactivé",
        enabled_note: "Après le mot de passe, la connexion demande le code de votre application d’authentification ou un code de secours. Pour le désactiver, confirmez avec votre mot de passe et un code.",
        pending_note: "Scannez ce QR code avec votre application d’authentification, ou saisissez la clé ci-dessous, puis entrez le code affiché pour confirmer.",
        disabled_note: "Ajoutez au mot de passe un code à six chiffres, généré par une application d’authentification sur votre téléphone. Un mot de passe volé ne suffira plus.",
        qr_alt: "QR code à scanner avec l’application d’authentification",
        key: "Clé :",
        app_code: "Code de l’application",
        enable: "Activer",
        start: "Activer le second facteur",
        disable: "Désactiver le second facteur",
        wrong_code: "Code incorrect. Vérifiez l’heure du téléphone, puis réessayez.",
    },
    recovery: RecoveryCopy {
        title: "Codes de secours",
        show: "Conservez ces codes dans un endroit sûr. Ils ne seront affichés qu’une fois.",
        expired: "Ces codes ne sont plus affichables. Générez une nouvelle liste si vous ne les avez pas conservés.",
        note: "Chaque code remplace un code de l’application une seule fois. Une nouvelle liste invalide tous les codes précédents.",
        regenerate: "Générer de nouveaux codes",
    },
    change: PasswordCopy {
        managed: "Le mot de passe est défini par la configuration du contrôleur : modifiez-le à cet endroit, puis redémarrez le contrôleur.",
        changed: "Mot de passe modifié.",
        note: "Les autres appareils connectés seront déconnectés.",
        current: "Mot de passe actuel",
        confirm: "Confirmer le nouveau mot de passe",
        submit: "Changer le mot de passe",
        wrong_current: "Mot de passe actuel incorrect.",
    },
    delete: DeleteCopy {
        managed_title: "Suppression du compte",
        managed: "Ce compte est géré par la configuration du contrôleur. Pour le supprimer, retirez-le de cette configuration.",
        title: "Supprimer mon compte",
        note: "Votre compte, vos écrans et leurs accès seront supprimés définitivement. Les comptes des autres utilisateurs seront conservés.",
        confirm: "Supprimer définitivement votre compte et ses écrans ?",
    },
};

const ENGLISH: AccountCopy = AccountCopy {
    access: AccessCopy {
        title: "Account",
        eyebrow: "Account",
        headline_top: "Account",
        headline_bottom: "security.",
        intro: "The second factor is disabled.",
        card_title: "Second factor (TOTP)",
        submit: "",
        status: "",
    },
    back: "← Back to screens",
    sign_out: "Sign out",
    password: "Password",
    factor_code: "Authenticator or recovery code",
    wrong_credentials: "Incorrect password or code.",
    totp: TotpCopy {
        enabled_intro: "The second factor is enabled.",
        enabled_status: "Enabled",
        pending_status: "Setup in progress",
        disabled_status: "Disabled",
        enabled_note: "After entering your password, sign in with a code from your authenticator app or a recovery code. To disable the second factor, confirm with your password and a code.",
        pending_note: "Scan this QR code with your authenticator app or enter the key below, then enter the code shown in the app to confirm.",
        disabled_note: "Add a six-digit code generated by an authenticator app on your phone. A stolen password alone will no longer be enough to sign in.",
        qr_alt: "QR code to scan with your authenticator app",
        key: "Key:",
        app_code: "Authenticator code",
        enable: "Enable",
        start: "Enable the second factor",
        disable: "Disable the second factor",
        wrong_code: "Incorrect code. Check the time on your phone, then try again.",
    },
    recovery: RecoveryCopy {
        title: "Recovery codes",
        show: "Keep these codes in a safe place. They will only be shown once.",
        expired: "These codes are no longer available. Generate a new list if you did not save them.",
        note: "Each code can replace a code from your authenticator app once. A new list invalidates all previous codes.",
        regenerate: "Generate new codes",
    },
    change: PasswordCopy {
        managed: "Your password is set in the controller configuration. Change it there, then restart the controller.",
        changed: "Password changed.",
        note: "Other devices signed in to your account will be signed out.",
        current: "Current password",
        confirm: "Confirm your new password",
        submit: "Change password",
        wrong_current: "Incorrect current password.",
    },
    delete: DeleteCopy {
        managed_title: "Account deletion",
        managed: "This account is managed in the controller configuration. To delete it, remove it from that configuration.",
        title: "Delete my account",
        note: "Your account, screens, and access to those screens will be permanently deleted. Other users’ accounts will be kept.",
        confirm: "Permanently delete your account and its screens?",
    },
};

#[derive(Default)]
struct Failures<'a> {
    totp: &'a str,
    recovery: &'a str,
    password: &'a str,
    delete: &'a str,
    identity: &'a str,
}

#[derive(Template)]
#[template(path = "accounts/manage.html")]
struct AccountTemplate<'a> {
    page: Page<'a>,
    fields: AccountFields<'a>,
    copy: &'static AccountCopy,
    failures: Failures<'a>,
    intro: &'static str,
    totp_enabled: bool,
    recovery_running_low: bool,
    recovery_count: String,
    minimum_password_length: usize,
    new_password_label: String,
    require_local_proof: bool,
    can_submit_change: bool,
    can_start_totp: bool,
}

fn account_copy(locale: Locale) -> &'static AccountCopy {
    match locale {
        Locale::French => &FRENCH,
        Locale::English => &ENGLISH,
    }
}

pub fn render_account(
    screen: Screen<'_>,
    fields: AccountFields<'_>,
) -> Result<String, askama::Error> {
    let copy = account_copy(screen.locale);
    let new_password_label = match screen.locale {
        Locale::French => {
            format!("Nouveau mot de passe ({MIN_EMAIL_MODE_PASSWORD} caractères minimum)")
        }
        Locale::English => format!("New password (at least {MIN_EMAIL_MODE_PASSWORD} characters)"),
    };
    let mut failures = Failures::default();
    if let Some(failure) = fields.failure {
        let place = match failure {
            AccountFailure::TotpCode | AccountFailure::TotpCredentials => &mut failures.totp,
            AccountFailure::RecoveryCredentials => &mut failures.recovery,
            AccountFailure::CurrentPassword | AccountFailure::InvalidPassword(_) => {
                &mut failures.password
            }
            AccountFailure::DeleteCredentials => &mut failures.delete,
            AccountFailure::IdentityProof => &mut failures.identity,
            AccountFailure::StaleSetup => &mut failures.totp,
        };
        *place = failure.text(screen.locale);
    }

    let mut page = Page::new(screen, &copy.access, "", fields.csrf, "", "");
    page.has_nav = true;
    let totp_enabled = matches!(fields.totp, TotpState::Enabled { .. });
    let (recovery_running_low, recovery_count) = match fields.totp {
        TotpState::Enabled { remaining, .. } => recovery_count(screen.locale, remaining),
        _ => (false, String::new()),
    };
    let intro = if totp_enabled {
        copy.totp.enabled_intro
    } else {
        copy.access.intro
    };
    let Permissions {
        require_local_proof,
        can_submit_change,
        can_start_totp,
    } = Permissions::new(fields.identity.as_ref());

    AccountTemplate {
        page,
        fields,
        copy,
        failures,
        intro,
        totp_enabled,
        recovery_running_low,
        recovery_count,
        minimum_password_length: MIN_EMAIL_MODE_PASSWORD,
        new_password_label,
        require_local_proof,
        can_submit_change,
        can_start_totp,
    }
    .render()
}

/// Whether few codes remain, and the sentence that says how many.
pub fn recovery_count(locale: Locale, remaining: i64) -> (bool, String) {
    let running_low = remaining <= 2;
    let text = match (locale, running_low) {
        (Locale::French, true) => format!(
            "{remaining} codes de secours restants. Générez une nouvelle liste avant de les épuiser."
        ),
        (Locale::French, false) => format!("{remaining} codes de secours disponibles."),
        (Locale::English, true) if remaining == 1 => {
            "1 recovery code remaining. Generate a new list before you run out.".to_owned()
        }
        (Locale::English, true) => {
            format!("{remaining} recovery codes remaining. Generate a new list before you run out.")
        }
        (Locale::English, false) => format!("{remaining} recovery codes available."),
    };
    (running_low, text)
}

fn translated_password_problem(locale: Locale, failure: &str) -> &str {
    match (locale, failure) {
        (Locale::English, "Le mot de passe doit comporter au moins 12 caractères.") => {
            "The password must contain at least 12 characters."
        }
        (Locale::English, "Les deux mots de passe ne correspondent pas.") => {
            "The passwords do not match."
        }
        _ => failure,
    }
}
