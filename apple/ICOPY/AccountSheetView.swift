import AuthenticationServices
import SwiftUI

struct AccountSheetView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.dismiss) private var dismiss

    @State private var isRegisterMode = false
    @State private var email = ""
    @State private var password = ""
    @State private var showDangerZone = false
    @State private var deleteText = ""

    private var t: ICopyL10n { model.l10n }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 18) {
                    if !model.account.signedIn {
                        signInHeader
                        signInCard
                    } else if !model.account.unlocked || model.generatedRecoveryKey != nil {
                        E2EEUnlockView(model: model)
                    } else {
                        manageAccountView
                    }
                }
                .padding(18)
            }
            .background(ICopyTheme.bg.ignoresSafeArea())
            .navigationTitle(model.account.signedIn
                ? (t.isVi ? "Tài khoản Cloud" : "Cloud Account")
                : (t.isVi ? "Đăng nhập ICOPY" : "Sign in to ICOPY"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: {
                        Label(t.close, systemImage: "xmark.circle")
                    }
                }
            }
        }
        .preferredColorScheme(.light)
    }

    // MARK: - Signed Out Header

    private var signInHeader: some View {
        VStack(spacing: 10) {
            ZStack {
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .fill(ICopyTheme.brandGradient)
                    .frame(width: 60, height: 60)
                    .shadow(color: ICopyTheme.primary.opacity(0.25), radius: 10, y: 4)
                Image(systemName: "link")
                    .font(.system(size: 26, weight: .bold))
                    .foregroundStyle(.white)
            }

            Text(t.isVi ? "Đăng nhập ICOPY" : "Sign in to ICOPY")
                .font(.system(size: 22, weight: .heavy, design: .rounded))
                .foregroundStyle(ICopyTheme.ink)

            Text(t.isVi
                 ? "Tự động ghép thiết bị cùng tài khoản và đồng bộ xuyên mạng LAN."
                 : "Auto-pair devices on the same account and sync across networks.")
                .font(.subheadline)
                .foregroundStyle(ICopyTheme.muted)
                .multilineTextAlignment(.center)

            HStack(spacing: 8) {
                badgePill("lock.shield.fill", "E2EE")
                badgePill("bolt.fill", "Auto-Pair")
                badgePill("eye.slash.fill", t.isVi ? "Không lưu lịch sử" : "Zero History")
            }
        }
    }

    private func badgePill(_ icon: String, _ title: String) -> some View {
        HStack(spacing: 4) {
            Image(systemName: icon)
                .font(.system(size: 10.5, weight: .semibold))
                .foregroundStyle(ICopyTheme.primary)
            Text(title)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(ICopyTheme.ink)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Color.white, in: Capsule())
        .overlay(Capsule().stroke(ICopyTheme.cardBorder, lineWidth: 1))
    }

    // MARK: - Email + Password Card

    private var signInCard: some View {
        VStack(spacing: 14) {
            // Segmented Login / Register
            HStack(spacing: 6) {
                modeTab(title: t.isVi ? "Đăng nhập" : "Sign in", icon: "person.fill", active: !isRegisterMode) {
                    isRegisterMode = false
                }
                modeTab(title: t.isVi ? "Đăng ký" : "Register", icon: "person.badge.plus", active: isRegisterMode) {
                    isRegisterMode = true
                }
            }
            .padding(4)
            .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 14, style: .continuous))

            VStack(spacing: 10) {
                HStack(spacing: 10) {
                    Image(systemName: "envelope.fill")
                        .foregroundStyle(ICopyTheme.muted)
                    TextField("Email", text: $email)
                        .keyboardType(.emailAddress)
                        .textContentType(.emailAddress)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                }
                .padding(13)
                .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 13, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

                HStack(spacing: 10) {
                    Image(systemName: "lock.fill")
                        .foregroundStyle(ICopyTheme.muted)
                    SecureField(t.isVi ? "Mật khẩu" : "Password", text: $password)
                        .textContentType(isRegisterMode ? .newPassword : .password)
                }
                .padding(13)
                .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 13, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
            }

            Button {
                let cleanEmail = email.trimmingCharacters(in: .whitespacesAndNewlines)
                guard !cleanEmail.isEmpty, !password.isEmpty else {
                    model.showToast(t.isVi ? "Vui lòng nhập đầy đủ email và mật khẩu." : "Please enter both email and password.")
                    return
                }
                if isRegisterMode {
                    model.registerWithPassword(email: cleanEmail, password: password) { ok in
                        if ok { dismiss() }
                    }
                } else {
                    model.loginWithPassword(email: cleanEmail, password: password) { ok in
                        if ok { dismiss() }
                    }
                }
            } label: {
                HStack(spacing: 8) {
                    if model.isBusy {
                        ProgressView().tint(.white)
                    } else {
                        Image(systemName: isRegisterMode ? "person.badge.plus" : "arrow.right.circle.fill")
                    }
                    Text(isRegisterMode
                         ? (t.isVi ? "Tạo tài khoản & Đồng bộ" : "Create Account & Sync")
                         : (t.isVi ? "Đăng nhập & Đồng bộ" : "Sign in & Sync"))
                }
                .font(.system(size: 15, weight: .bold))
                .foregroundStyle(.white)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 14)
                .background(ICopyTheme.brandGradient, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                .shadow(color: ICopyTheme.primary.opacity(0.22), radius: 8, y: 3)
            }
            .disabled(model.isBusy)

            // Required Guest / LAN-only option (App Store Guideline 5.1.1(v))
            Button {
                dismiss()
            } label: {
                Label(t.isVi ? "Tiếp tục không cần đăng nhập (Chỉ LAN)" : "Continue without signing in (LAN only)", systemImage: "wifi")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(ICopyTheme.muted)
                    .padding(.vertical, 6)
            }

            if !model.account.serverURL.isEmpty,
               let privacyURL = URL(string: "\(model.account.serverURL)/privacy"),
               let termsURL = URL(string: "\(model.account.serverURL)/terms") {
                HStack(spacing: 16) {
                    Link(t.isVi ? "Chính sách bảo mật" : "Privacy Policy", destination: privacyURL)
                    Link(t.isVi ? "Điều khoản" : "Terms", destination: termsURL)
                }
                .font(.caption)
                .foregroundStyle(ICopyTheme.primary)
            }
        }
        .padding(18)
        .background(Color.white, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
    }

    private func modeTab(title: String, icon: String, active: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Label(title, systemImage: icon)
                .font(.system(size: 13.5, weight: .semibold))
                .frame(maxWidth: .infinity)
                .padding(.vertical, 9)
                .background(active ? Color.white : Color.clear, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                .foregroundStyle(active ? ICopyTheme.primary : ICopyTheme.muted)
                .shadow(color: active ? ICopyTheme.ink.opacity(0.06) : .clear, radius: 4, y: 1)
        }
        .buttonStyle(.plain)
    }

    // MARK: - Signed In Management Card

    private var manageAccountView: some View {
        VStack(spacing: 16) {
            // User Info Card
            HStack(spacing: 12) {
                ZStack {
                    Circle()
                        .fill(ICopyTheme.brandGradient)
                        .frame(width: 44, height: 44)
                    Image(systemName: "person.fill")
                        .font(.system(size: 20))
                        .foregroundStyle(.white)
                }
                VStack(alignment: .leading, spacing: 3) {
                    Text(model.account.email ?? "ICOPY User")
                        .font(.system(size: 15, weight: .bold))
                        .foregroundStyle(ICopyTheme.ink)
                        .lineLimit(1)
                    let connected = model.account.relayStatus == "connected"
                    HStack(spacing: 5) {
                        Circle()
                            .fill(connected ? ICopyTheme.emerald : Color.orange)
                            .frame(width: 7, height: 7)
                        Text(connected
                             ? (t.isVi ? "Cloud E2EE đã kết nối" : "Cloud E2EE connected")
                             : (t.isVi ? "Đang kết nối Cloud..." : "Connecting to Cloud..."))
                            .font(.caption.weight(.medium))
                            .foregroundStyle(ICopyTheme.muted)
                    }
                }
                Spacer()
                Button {
                    model.syncCloudDevices()
                } label: {
                    Label(t.syncDevices, systemImage: "arrow.triangle.2.circlepath")
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(ICopyTheme.primary)
                        .padding(.horizontal, 11)
                        .padding(.vertical, 8)
                        .background(ICopyTheme.primarySoft, in: Capsule())
                }
                .buttonStyle(.plain)
            }
            .padding(16)
            .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

            // Sync Mode Selector
            VStack(alignment: .leading, spacing: 10) {
                Text(t.isVi ? "CHẾ ĐỘ ĐỒNG BỘ" : "SYNC MODE")
                    .font(.system(size: 11, weight: .bold))
                    .tracking(0.7)
                    .foregroundStyle(ICopyTheme.muted)

                HStack(spacing: 6) {
                    syncModeBtn("auto", t.isVi ? "Tự động" : "Auto", "bolt.horizontal.fill")
                    syncModeBtn("lan_only", t.isVi ? "Chỉ LAN" : "LAN Only", "wifi")
                    syncModeBtn("cloud_only", t.isVi ? "Chỉ Cloud" : "Cloud Only", "icloud.fill")
                }
                .padding(4)
                .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .padding(16)
            .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

            // Sign Out
            Button {
                model.logout()
                dismiss()
            } label: {
                Label(t.isVi ? "Đăng xuất" : "Sign out", systemImage: "rectangle.portrait.and.arrow.right")
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(ICopyTheme.ink)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 14)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
            }
            .buttonStyle(.plain)

            // Collapsible Delete Account (non-intimidating per AGENTS.md)
            VStack(alignment: .leading, spacing: 10) {
                DisclosureGroup(isExpanded: $showDangerZone) {
                    VStack(alignment: .leading, spacing: 10) {
                        Text(t.isVi
                             ? "Nhập DELETE để xác nhận xóa toàn bộ dữ liệu tài khoản trên máy chủ."
                             : "Type DELETE to confirm permanent deletion of your account data.")
                            .font(.caption)
                            .foregroundStyle(ICopyTheme.danger)

                        TextField("DELETE", text: $deleteText)
                            .textInputAutocapitalization(.characters)
                            .autocorrectionDisabled()
                            .padding(11)
                            .background(Color.white, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                            .overlay(RoundedRectangle(cornerRadius: 11, style: .continuous).stroke(ICopyTheme.danger.opacity(0.35), lineWidth: 1))

                        Button {
                            if deleteText.trimmingCharacters(in: .whitespaces).uppercased() == "DELETE" {
                                model.deleteAccount()
                                deleteText = ""
                                dismiss()
                            } else {
                                model.showToast(t.isVi ? "Vui lòng nhập chính xác DELETE" : "Please type DELETE to confirm")
                            }
                        } label: {
                            Label(t.isVi ? "Xác nhận xóa vĩnh viễn" : "Confirm Permanent Deletion", systemImage: "trash.fill")
                                .font(.system(size: 14, weight: .bold))
                                .foregroundStyle(.white)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 12)
                                .background(ICopyTheme.danger, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        }
                        .buttonStyle(.plain)
                    }
                    .padding(.top, 8)
                } label: {
                    Label(t.isVi ? "Xóa tài khoản vĩnh viễn" : "Delete account permanently", systemImage: "trash")
                        .font(.system(size: 13.5, weight: .semibold))
                        .foregroundStyle(ICopyTheme.danger)
                }
            }
            .padding(16)
            .background(ICopyTheme.dangerSoft, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).stroke(ICopyTheme.danger.opacity(0.22), lineWidth: 1))
        }
    }

    private func syncModeBtn(_ tag: String, _ title: String, _ icon: String) -> some View {
        let active = model.account.syncMode == tag
        return Button {
            model.setSyncMode(tag)
        } label: {
            VStack(spacing: 4) {
                Image(systemName: icon)
                    .font(.system(size: 14, weight: .semibold))
                Text(title)
                    .font(.system(size: 12, weight: .semibold))
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 10)
            .background(active ? Color.white : Color.clear, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
            .foregroundStyle(active ? ICopyTheme.primary : ICopyTheme.muted)
            .overlay(
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .stroke(active ? ICopyTheme.primary.opacity(0.4) : .clear, lineWidth: 1.5)
            )
        }
        .buttonStyle(.plain)
    }
}
