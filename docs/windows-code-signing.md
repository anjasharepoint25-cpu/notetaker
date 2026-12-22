# Signing the Windows installer

Windows shows "Windows protected your PC" (SmartScreen) for installers that aren't
signed. Signing tells Windows who made the file and that nobody changed it.

Three things to know first:

- **Only the Microsoft Store avoids the warning completely.** Microsoft signs the
  package itself, for free. See the next section.
- **No certificate removes the warning on day one any more.** Since 2024 even the
  expensive "EV" certificates no longer get instant trust. Windows builds trust as
  people download and run the signed installer, and the warning fades after that.
  An unsigned installer never builds that trust.
- **The build is ready.** `.github/workflows/windows.yml` signs automatically as soon
  as the secrets for one of the options below are added under the repository's
  **Settings → Secrets and variables → Actions**. Until then it builds an unsigned
  installer, as before, and says so in the run's summary.

## Without a certificate: the Microsoft Store (free)

An individual developer account is free; Microsoft checks an ID document. The
"Windows app" workflow already builds the package and test-installs it.

1. The name "Notetakers 0.4.0" is reserved in Partner Center. Its identity is filled
   in at the top of `app-rust/msix/make_msix.ps1`.
2. Download `Notetaker-Microsoft-Store-package` from the newest green "Windows app"
   run and unzip it.
3. In [Partner Center](https://partner.microsoft.com/dashboard/apps-and-games/overview),
   open the app, upload the `.msix` under **Packages**, fill in the other sections and
   choose **Submit for certification**.

The Store doesn't accept a version that starts with 0, so the package version is the
app version with 1 added to the first number (app 0.4.0 is package 1.4.0.0).

To pack for another Store account, pass its values to `make_msix.ps1` (`-Name`,
`-Publisher`, `-PublisherName`, `-DisplayName`).

The Store also asks for a privacy policy link ([PRIVACY.md](../PRIVACY.md)), screenshots, and why the app needs
`runFullTrust` (it is a normal desktop app that records audio). An installer
downloaded from GitHub stays unsigned and keeps showing the warning.

## Certificates (prices checked December 2026)

| Option | Cost | Works from Indonesia? | Signs in GitHub automatically? |
|---|---|---|---|
| **SignPath Foundation** | Free | Yes | Yes (you approve each release on signpath.io) |
| **Certum Open Source Code Signing** | €49 | Yes | Not easily: each signing needs a code from the SimplySign phone app |
| **SSL.com IV certificate + eSigner** | about US$249 a year + from US$20 a month for eSigner | Yes | Yes, but needs its own sign step (not wired up yet) |
| **Azure Artifact Signing** (formerly Trusted Signing) | about US$10 a month | **No**: organizations in the US, Canada, EU and UK, individuals in the US and Canada | Yes (option A in the workflow) |

### Free: SignPath Foundation

SignPath gives free certificates to open-source projects. Notetaker is public and MIT
licensed. SignPath also wants "a certain verifiable reputation" for programs, so a
young project with few users may be turned down. They also ask for:

- two-factor sign-in on GitHub and SignPath for everyone on the team,
- a short "code signing policy" section on the download page (README),
- that each release is approved by hand on signpath.io,
- that the app's privacy behaviour is described (Notetaker sends audio or text to
  Deepgram, Gemini or Claude only when the user picks those engines).

Apply at <https://signpath.org/apply>. When accepted, add to GitHub:

- secret `SIGNPATH_API_TOKEN`
- variables `SIGNPATH_ORGANIZATION_ID`, `SIGNPATH_PROJECT_SLUG`, `SIGNPATH_SIGNING_POLICY_SLUG`

Then start the "Windows app" workflow by hand ("Run workflow"). After you approve the
request on signpath.io, the run uploads a second artifact,
`Notetaker-Windows-installer-signed`. This signs the installer; the app inside it
stays unsigned, which Windows doesn't warn about once it's installed.

### If SignPath says no: Certum Open Source (€49)

Cheapest paid option for an individual open-source developer. The key stays in
Certum's cloud and each signing is unlocked with a code from the SimplySign phone
app, so it is awkward to automate. You would download the installer from GitHub and
sign it on your own computer with `signtool` (Windows) or `osslsigncode` (Mac/Linux).

### For a company: Azure Artifact Signing

The simplest to automate and cheap, but only for organizations in the US, Canada,
the EU or the UK. If you have one there, add:

- secrets `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`
- variables `ARTIFACT_SIGNING_ENDPOINT` (e.g. `https://wus2.codesigning.azure.net`),
  `ARTIFACT_SIGNING_ACCOUNT`, `ARTIFACT_SIGNING_PROFILE`

### A certificate as a .pfx file (option B)

Newer certificates are no longer sold as files (the key must stay on a token or in
the seller's cloud), so this is mainly for an older certificate, or for testing the
signing steps with a self-signed one. Add the secrets `WINDOWS_CERTIFICATE` (the
.pfx, base64-encoded) and `WINDOWS_CERTIFICATE_PASSWORD`, and optionally the
variable `WINDOWS_TIMESTAMP_URL`.

## Sources

- Microsoft: [SmartScreen reputation](https://learn.microsoft.com/windows/apps/package-and-deploy/smartscreen-reputation),
  [code signing options](https://learn.microsoft.com/windows/apps/package-and-deploy/code-signing-options)
- Tauri: [Windows code signing](https://v2.tauri.app/distribute/sign/windows/)
- Microsoft: [Artifact Signing pricing](https://azure.microsoft.com/en-us/pricing/details/artifact-signing/),
  [availability outside the US and Canada](https://learn.microsoft.com/en-us/answers/questions/2243504/trusted-signing-for-other-countries)
- SignPath: [terms for open-source projects](https://signpath.org/terms),
  [GitHub action](https://github.com/SignPath/github-action-submit-signing-request)
- Certum: [Open Source Code Signing](https://shop.certum.eu/open-source-code-signing-on-simplysign.html)
- SSL.com: [IV code signing](https://www.ssl.com/certificates/code-signing/), [eSigner pricing](https://ssl.com/guide/esigner-pricing-for-code-signing/)
