//! Error codes and stages (spec chapter 14).

use std::fmt;

/// `E-<CATEGORY>-<DETAIL>` codes (spec 14.2, 14.4-14.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    SyntaxUnexpectedToken,
    SyntaxCaseElse,
    NameUndefined,
    NameDuplicate,
    TypeMismatch,
    TypeArity,
    TypeCall,
    TypeCommandEnv,
    TypeCommandNoEnv,
    TypeCommandConflict,
    TypeCommandEffect,
    TypeCommandName,
    TypeCommandDuplicate,
    TypeCommandSyntax,
    TypeCommandSchema,
    TypeCommandOption,
    TypeEnvConstruct,
    TypeWithinSpec,
    TypeWithinExceeded,
    TypeWithinUnproven,
    TypeAccess,
    TypeFieldDuplicate,
    TypeCaseDuplicate,
    TypeKeyword,
    TypeIllformed,
    TypeSecretNonString,
    TypeBound,
    TypeInstance,
    TypeRefinement,
    TypeRefinementUnproven,
    ModuleCycle,
    ModuleUnresolved,
    ModuleDeepImport,
    ModuleLockStale,
    ModuleConfirmTarget,
    RuntimeDivByZero,
    RuntimeCommandNonzero,
    RuntimeAccess,
    RuntimeCast,
    RuntimeRefinement,
    RuntimeValue,
    RuntimeRegex,
    RuntimeTimeout,
    RuntimeUntilExhausted,
    RuntimeSessionClosed,
    RuntimeInterrupted,
    RuntimeWithinMissed,
    IoStdinRead,
    IoEnvResolve,
    IoImageMissing,
    IoImageDigest,
    IoCommandMissing,
    IoFs,
    IoModuleHashMismatch,
    IoModuleRevMoved,
    IoDataDecode,
    IoSecretProvider,
    IoSecretRef,
    IoSecretUnreachable,
    IoSecretAuth,
    IoSecretNotFound,
    CliUsage,
    CliNotConfirmed,
}

impl ErrorCode {
    pub const ALL: &[ErrorCode] = &[
        ErrorCode::SyntaxUnexpectedToken,
        ErrorCode::SyntaxCaseElse,
        ErrorCode::NameUndefined,
        ErrorCode::NameDuplicate,
        ErrorCode::TypeMismatch,
        ErrorCode::TypeArity,
        ErrorCode::TypeCall,
        ErrorCode::TypeCommandEnv,
        ErrorCode::TypeCommandNoEnv,
        ErrorCode::TypeCommandConflict,
        ErrorCode::TypeCommandEffect,
        ErrorCode::TypeCommandName,
        ErrorCode::TypeCommandDuplicate,
        ErrorCode::TypeCommandSyntax,
        ErrorCode::TypeCommandSchema,
        ErrorCode::TypeCommandOption,
        ErrorCode::TypeEnvConstruct,
        ErrorCode::TypeWithinSpec,
        ErrorCode::TypeWithinExceeded,
        ErrorCode::TypeWithinUnproven,
        ErrorCode::TypeAccess,
        ErrorCode::TypeFieldDuplicate,
        ErrorCode::TypeCaseDuplicate,
        ErrorCode::TypeKeyword,
        ErrorCode::TypeIllformed,
        ErrorCode::TypeSecretNonString,
        ErrorCode::TypeBound,
        ErrorCode::TypeInstance,
        ErrorCode::TypeRefinement,
        ErrorCode::TypeRefinementUnproven,
        ErrorCode::ModuleCycle,
        ErrorCode::ModuleUnresolved,
        ErrorCode::ModuleDeepImport,
        ErrorCode::ModuleLockStale,
        ErrorCode::ModuleConfirmTarget,
        ErrorCode::RuntimeDivByZero,
        ErrorCode::RuntimeCommandNonzero,
        ErrorCode::RuntimeAccess,
        ErrorCode::RuntimeCast,
        ErrorCode::RuntimeRefinement,
        ErrorCode::RuntimeValue,
        ErrorCode::RuntimeRegex,
        ErrorCode::RuntimeTimeout,
        ErrorCode::RuntimeUntilExhausted,
        ErrorCode::RuntimeSessionClosed,
        ErrorCode::RuntimeInterrupted,
        ErrorCode::RuntimeWithinMissed,
        ErrorCode::IoStdinRead,
        ErrorCode::IoEnvResolve,
        ErrorCode::IoImageMissing,
        ErrorCode::IoImageDigest,
        ErrorCode::IoCommandMissing,
        ErrorCode::IoFs,
        ErrorCode::IoModuleHashMismatch,
        ErrorCode::IoModuleRevMoved,
        ErrorCode::IoDataDecode,
        ErrorCode::IoSecretProvider,
        ErrorCode::IoSecretRef,
        ErrorCode::IoSecretUnreachable,
        ErrorCode::IoSecretAuth,
        ErrorCode::IoSecretNotFound,
        ErrorCode::CliUsage,
        ErrorCode::CliNotConfirmed,
    ];

    pub fn text(self) -> &'static str {
        match self {
            ErrorCode::SyntaxUnexpectedToken => "E-SYNTAX-UNEXPECTED-TOKEN",
            ErrorCode::SyntaxCaseElse => "E-SYNTAX-CASE-ELSE",
            ErrorCode::NameUndefined => "E-NAME-UNDEFINED",
            ErrorCode::NameDuplicate => "E-NAME-DUPLICATE",
            ErrorCode::TypeMismatch => "E-TYPE-MISMATCH",
            ErrorCode::TypeArity => "E-TYPE-ARITY",
            ErrorCode::TypeCall => "E-TYPE-CALL",
            ErrorCode::TypeCommandEnv => "E-TYPE-COMMAND-ENV",
            ErrorCode::TypeCommandNoEnv => "E-TYPE-COMMAND-NOENV",
            ErrorCode::TypeCommandConflict => "E-TYPE-COMMAND-CONFLICT",
            ErrorCode::TypeCommandEffect => "E-TYPE-COMMAND-EFFECT",
            ErrorCode::TypeCommandName => "E-TYPE-COMMAND-NAME",
            ErrorCode::TypeCommandDuplicate => "E-TYPE-COMMAND-DUPLICATE",
            ErrorCode::TypeCommandSyntax => "E-TYPE-COMMAND-SYNTAX",
            ErrorCode::TypeCommandSchema => "E-TYPE-COMMAND-SCHEMA",
            ErrorCode::TypeCommandOption => "E-TYPE-COMMAND-OPTION",
            ErrorCode::TypeEnvConstruct => "E-TYPE-ENV-CONSTRUCT",
            ErrorCode::TypeWithinSpec => "E-TYPE-WITHIN-SPEC",
            ErrorCode::TypeWithinExceeded => "E-TYPE-WITHIN-EXCEEDED",
            ErrorCode::TypeWithinUnproven => "E-TYPE-WITHIN-UNPROVEN",
            ErrorCode::TypeAccess => "E-TYPE-ACCESS",
            ErrorCode::TypeFieldDuplicate => "E-TYPE-FIELD-DUPLICATE",
            ErrorCode::TypeCaseDuplicate => "E-TYPE-CASE-DUPLICATE",
            ErrorCode::TypeKeyword => "E-TYPE-KEYWORD",
            ErrorCode::TypeIllformed => "E-TYPE-ILLFORMED",
            ErrorCode::TypeSecretNonString => "E-TYPE-SECRET-NON-STRING",
            ErrorCode::TypeBound => "E-TYPE-BOUND",
            ErrorCode::TypeInstance => "E-TYPE-INSTANCE",
            ErrorCode::TypeRefinement => "E-TYPE-REFINEMENT",
            ErrorCode::TypeRefinementUnproven => "E-TYPE-REFINEMENT-UNPROVEN",
            ErrorCode::ModuleCycle => "E-MODULE-CYCLE",
            ErrorCode::ModuleUnresolved => "E-MODULE-UNRESOLVED",
            ErrorCode::ModuleDeepImport => "E-MODULE-DEEP-IMPORT",
            ErrorCode::ModuleLockStale => "E-MODULE-LOCK-STALE",
            ErrorCode::ModuleConfirmTarget => "E-MODULE-CONFIRM-TARGET",
            ErrorCode::RuntimeDivByZero => "E-RUNTIME-DIV-BY-ZERO",
            ErrorCode::RuntimeCommandNonzero => "E-RUNTIME-COMMAND-NONZERO",
            ErrorCode::RuntimeAccess => "E-RUNTIME-ACCESS",
            ErrorCode::RuntimeCast => "E-RUNTIME-CAST",
            ErrorCode::RuntimeRefinement => "E-RUNTIME-REFINEMENT",
            ErrorCode::RuntimeValue => "E-RUNTIME-VALUE",
            ErrorCode::RuntimeRegex => "E-RUNTIME-REGEX",
            ErrorCode::RuntimeTimeout => "E-RUNTIME-TIMEOUT",
            ErrorCode::RuntimeUntilExhausted => "E-RUNTIME-UNTIL-EXHAUSTED",
            ErrorCode::RuntimeSessionClosed => "E-RUNTIME-SESSION-CLOSED",
            ErrorCode::RuntimeInterrupted => "E-RUNTIME-INTERRUPTED",
            ErrorCode::RuntimeWithinMissed => "E-RUNTIME-WITHIN-MISSED",
            ErrorCode::IoStdinRead => "E-IO-STDIN-READ",
            ErrorCode::IoEnvResolve => "E-IO-ENV-RESOLVE",
            ErrorCode::IoImageMissing => "E-IO-IMAGE-MISSING",
            ErrorCode::IoImageDigest => "E-IO-IMAGE-DIGEST",
            ErrorCode::IoCommandMissing => "E-IO-COMMAND-MISSING",
            ErrorCode::IoFs => "E-IO-FS",
            ErrorCode::IoModuleHashMismatch => "E-IO-MODULE-HASH-MISMATCH",
            ErrorCode::IoModuleRevMoved => "E-IO-MODULE-REV-MOVED",
            ErrorCode::IoDataDecode => "E-IO-DATA-DECODE",
            ErrorCode::IoSecretProvider => "E-IO-SECRET-PROVIDER",
            ErrorCode::IoSecretRef => "E-IO-SECRET-REF",
            ErrorCode::IoSecretUnreachable => "E-IO-SECRET-UNREACHABLE",
            ErrorCode::IoSecretAuth => "E-IO-SECRET-AUTH",
            ErrorCode::IoSecretNotFound => "E-IO-SECRET-NOT-FOUND",
            ErrorCode::CliUsage => "E-CLI-USAGE",
            ErrorCode::CliNotConfirmed => "E-CLI-NOT-CONFIRMED",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// `W-<CATEGORY>-<DETAIL>` advisory codes (spec 14.2): a probable mistake
/// that is not an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AdvisoryCode {
    AsyncUnused,
    AsyncUnawaited,
    CommandOption,
    CommandMisspelt,
    SecretCommandLine,
    RegexPattern,
    DocParamUnknown,
    CliParamShadowed,
    ExportInconsistent,
    BoundRedundant,
    RefinementRefuted,
    WithinEmpty,
    WithinRedundant,
    ObsExport,
}

impl AdvisoryCode {
    pub const ALL: &[AdvisoryCode] = &[
        AdvisoryCode::AsyncUnused,
        AdvisoryCode::AsyncUnawaited,
        AdvisoryCode::CommandOption,
        AdvisoryCode::CommandMisspelt,
        AdvisoryCode::SecretCommandLine,
        AdvisoryCode::RegexPattern,
        AdvisoryCode::DocParamUnknown,
        AdvisoryCode::CliParamShadowed,
        AdvisoryCode::ExportInconsistent,
        AdvisoryCode::BoundRedundant,
        AdvisoryCode::RefinementRefuted,
        AdvisoryCode::WithinEmpty,
        AdvisoryCode::WithinRedundant,
        AdvisoryCode::ObsExport,
    ];

    pub fn text(self) -> &'static str {
        match self {
            AdvisoryCode::AsyncUnused => "W-ASYNC-UNUSED",
            AdvisoryCode::AsyncUnawaited => "W-ASYNC-UNAWAITED",
            AdvisoryCode::CommandOption => "W-COMMAND-OPTION",
            AdvisoryCode::CommandMisspelt => "W-COMMAND-MISSPELT",
            AdvisoryCode::SecretCommandLine => "W-SECRET-COMMAND-LINE",
            AdvisoryCode::RegexPattern => "W-REGEX-PATTERN",
            AdvisoryCode::DocParamUnknown => "W-DOC-PARAM-UNKNOWN",
            AdvisoryCode::CliParamShadowed => "W-CLI-PARAM-SHADOWED",
            AdvisoryCode::ExportInconsistent => "W-EXPORT-INCONSISTENT",
            AdvisoryCode::BoundRedundant => "W-BOUND-REDUNDANT",
            AdvisoryCode::RefinementRefuted => "W-REFINEMENT-REFUTED",
            AdvisoryCode::WithinEmpty => "W-WITHIN-EMPTY",
            AdvisoryCode::WithinRedundant => "W-WITHIN-REDUNDANT",
            AdvisoryCode::ObsExport => "W-OBS-EXPORT",
        }
    }
}

impl fmt::Display for AdvisoryCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// Where an error was found (spec 14.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    Syntax,
    Static,
    Runtime,
    Io,
    Cli,
}

impl Stage {
    pub const ALL: &[Stage] = &[
        Stage::Syntax,
        Stage::Static,
        Stage::Runtime,
        Stage::Io,
        Stage::Cli,
    ];

    pub fn text(self) -> &'static str {
        match self {
            Stage::Syntax => "syntax",
            Stage::Static => "static",
            Stage::Runtime => "runtime",
            Stage::Io => "io",
            Stage::Cli => "cli",
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}
