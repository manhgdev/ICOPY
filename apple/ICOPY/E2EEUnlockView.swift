import SwiftUI

struct E2EEUnlockView: View {
    @ObservedObject var model: ICopyViewModel
    @State private var passphrase = ""
    @State private var recoveryKey = ""
    @State private var enableBiometric = true
    @State private var savedRecoveryKey = false

    private var biometry: BiometricKeychain.BiometryKind {
        BiometricKeychain.availableBiometry()
    }

    var body: some View {
        Form {
            if let rk = model.generatedRecoveryKey {
                Section("Recovery Key") {
                    Text(rk)
                        .font(.system(.footnote, design: .monospaced).bold())
                        .textSelection(.enabled)
                    Toggle("I have saved my Recovery Key in a safe place", isOn: $savedRecoveryKey)
                    Button {
                        model.generatedRecoveryKey = nil
                    } label: {
                        Label("Done", systemImage: "checkmark.circle.fill")
                    }
                    .disabled(!savedRecoveryKey)
                }
            } else if !model.account.hasVault {
                Section("Set up End-to-End Encryption (E2EE)") {
                    SecureField("Sync passphrase (optional)", text: $passphrase)
                    if biometry != .none {
                        Toggle("Enable quick unlock with \(biometry.displayName)", isOn: $enableBiometric)
                    }
                    Button {
                        model.setupVault(passphrase: passphrase, enableBiometric: enableBiometric)
                    } label: {
                        Label("Create E2EE Vault & Enable Sync", systemImage: "lock.shield.fill")
                    }
                }
            } else {
                if biometry != .none && BiometricKeychain.hasStoredAmk() {
                    Section("Quick Unlock") {
                        Button {
                            model.unlockWithBiometrics()
                        } label: {
                            Label("Unlock with \(biometry.displayName)", systemImage: biometry.systemImage)
                                .font(.headline)
                                .frame(maxWidth: .infinity)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                }

                Section("Unlock with passphrase or Recovery Key") {
                    SecureField("Sync Passphrase", text: $passphrase)
                    TextField("Or Recovery Key (ICOPY-XXXXX-...)", text: $recoveryKey)
                        .textInputAutocapitalization(.characters)
                    if biometry != .none {
                        Toggle("Save to \(biometry.displayName) for next time", isOn: $enableBiometric)
                    }
                    Button {
                        model.unlockWithCredentials(
                            passphrase: passphrase,
                            recoveryKey: recoveryKey,
                            saveBiometric: enableBiometric
                        )
                    } label: {
                        Label("Unlock & Auto-Pair Devices", systemImage: "lock.open.fill")
                    }
                }
            }
        }
    }
}
