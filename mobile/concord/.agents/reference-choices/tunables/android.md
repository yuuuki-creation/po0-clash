## Tunables

| Item | Value | Basis | Citation or derivation |
|---|---|---|---|
| `android::abi::PACKAGE_CAPACITY` | 223 | C | Android installs a package only if its manifest name passes validateName, which allows ASCII letters, digits, `_` and `.` up to MAX_FILE_NAME_SIZE = 223 characters (Android 36 sources `android/content/pm/parsing/FrameworkParsingPackageUtils.java:58`, `:98-99`, called from `ApkLiteParseUtils.java:916-917`), so 223 bytes hold any name the host returns; the grow-and-retry path stays for anything else. |
