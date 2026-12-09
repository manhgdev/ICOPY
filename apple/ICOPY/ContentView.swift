import AVFoundation
import AVKit
import AuthenticationServices
import Combine
import CoreImage.CIFilterBuiltins
import PhotosUI
import SwiftUI
import UIKit
import UniformTypeIdentifiers

// MARK: - Design Tokens (1:1 Parity with Android & Desktop Frosted-Glass UI)

enum ICopyTheme {
    static let bg = Color(red: 0.973, green: 0.980, blue: 0.988) // #F8FAFC
    static let card = Color.white
    static let cardBorder = Color(red: 0.902, green: 0.925, blue: 0.961) // #E6ECF5
    static let ink = Color(red: 0.059, green: 0.090, blue: 0.165) // #0F172A
    static let muted = Color(red: 0.392, green: 0.455, blue: 0.545) // #64748B
    static let primary = Color(red: 0.145, green: 0.388, blue: 0.922) // #2563EB
    static let primarySoft = Color(red: 0.937, green: 0.965, blue: 1.0) // #EFF6FF
    static let emerald = Color(red: 0.063, green: 0.725, blue: 0.506) // #10B981
    static let emeraldSoft = Color(red: 0.925, green: 0.992, blue: 0.961) // #ECFDF5
    static let emeraldBorder = Color(red: 0.655, green: 0.953, blue: 0.816) // #A7F3D0
    static let emeraldText = Color(red: 0.016, green: 0.471, blue: 0.341) // #047857
    static let danger = Color(red: 0.863, green: 0.149, blue: 0.149) // #DC2626
    static let dangerSoft = Color(red: 0.996, green: 0.949, blue: 0.949) // #FEF2F2
    static let chipBg = Color(red: 0.945, green: 0.961, blue: 0.976) // #F1F5F9

    static let brandGradient = LinearGradient(
        colors: [primary, emerald],
        startPoint: .topLeading,
        endPoint: .bottomTrailing
    )
}

// MARK: - Localization Helper (EN canonical + 100% VI 1:1 parity)

struct ICopyL10n {
    let isVi: Bool

    var signIn: String { isVi ? "Đăng nhập" : "Sign in" }
    var cloudConnected: String { "Cloud" }
    var cloudConnecting: String { isVi ? "Cloud..." : "Cloud..." }
    var heroTitle: String { isVi ? "Thả mọi thứ. Đồng bộ mọi nơi." : "Drop anything. Sync everywhere." }
    var heroDevices: String { "iPhone · iPad · Mac ↔ Windows ↔ Linux ↔ Android ↔ Wear OS" }
    var statusReady: String { isVi ? "Đang sẵn sàng đồng bộ" : "Ready to sync" }
    var statusCloudLive: String { isVi ? "Đang sẵn sàng đồng bộ" : "Ready to sync" }
    var statusCloudWait: String { isVi ? "Đang kết nối Cloud..." : "Connecting to Cloud..." }
    var statusSending: String { isVi ? "Đang gửi nội dung..." : "Sending content..." }
    var statusNoPeers: String { isVi ? "Chưa ghép thiết bị" : "No paired devices" }

    var latestTitle: String { isVi ? "CLIPBOARD GẦN NHẤT" : "LATEST CLIPBOARD" }
    var emptyLatest: String {
        isVi ? "Chưa có nội dung nhận" : "No content received yet"
    }
    var copy: String { isVi ? "Sao chép" : "Copy" }
    var openOrShare: String { isVi ? "Mở / Chia sẻ" : "Open / Share" }
    var sendClipboard: String { isVi ? "Gửi clipboard ngay" : "Send Clipboard Now" }
    var sendMediaFile: String { isVi ? "Gửi File / Ảnh / Video" : "Send File / Photo / Video" }
    var pickPhotoVideo: String { isVi ? "Chọn Ảnh / Video từ Thư viện" : "Choose Photo / Video from Library" }
    var pickAnyFile: String { isVi ? "Chọn Tệp bất kỳ (Files)" : "Choose Any File (Files)" }
    var cancel: String { isVi ? "Hủy" : "Cancel" }
    var close: String { isVi ? "Đóng" : "Close" }
    var view: String { isVi ? "Xem" : "View" }
    var share: String { isVi ? "Chia sẻ" : "Share" }
    var openLink: String { isVi ? "Mở liên kết" : "Open Link" }

    var historyTitle: String { isVi ? "LỊCH SỬ GẦN ĐÂY" : "RECENT HISTORY" }
    var clearAll: String { isVi ? "Xóa hết" : "Clear all" }
    var emptyHistory: String { isVi ? "Chưa có lịch sử copy nào" : "No clipboard history yet" }
    var received: String { isVi ? "Đã nhận" : "Received" }
    var sent: String { isVi ? "Đã gửi" : "Sent" }

    var chipText: String { isVi ? "Văn bản (10 MiB)" : "Text (10 MiB)" }
    var chipLinks: String { isVi ? "Liên kết" : "Links" }
    var chipMedia: String { isVi ? "Media Full HD" : "Media Full HD" }

    var settingsAndPairing: String { isVi ? "Cài đặt & Kết nối" : "Settings & Pairing" }
    var pairedDevices: String { isVi ? "Thiết bị đã ghép" : "Paired Devices" }
    var nearbyLan: String { isVi ? "Thiết bị LAN xung quanh" : "Nearby LAN Devices" }
    var rescan: String { isVi ? "Quét lại" : "Rescan" }
    var revoke: String { isVi ? "Gỡ" : "Revoke" }
    var syncDevices: String { isVi ? "Đồng bộ máy" : "Sync Devices" }
    var thisDevice: String { isVi ? "Định danh máy này" : "This Device Identity" }
    var pairingCode: String { isVi ? "Mã ghép" : "Pairing Code" }
    var fingerprint: String { isVi ? "Vân tay SHA-256" : "SHA-256 Fingerprint" }
    var manualPair: String { isVi ? "Ghép thủ công (Mã & Vân tay)" : "Manual Pair (Code & Fingerprint)" }
    var pairDevice: String { isVi ? "Ghép thiết bị" : "Pair Device" }
    var noPairedYet: String { isVi ? "Chưa có thiết bị nào được ghép." : "No devices paired yet." }
    var noNearbyYet: String { isVi ? "Đang tìm thiết bị ICOPY trên cùng mạng Wi-Fi..." : "Searching for ICOPY devices on the same Wi-Fi..." }

    func pairedFooter(total: Int, onlineCloud: Int) -> String {
        if total == 0 {
            return isVi ? "Chưa ghép thiết bị" : "No paired devices"
        }
        if onlineCloud > 0 {
            return isVi ? "Đã ghép \(total) máy · \(onlineCloud) Cloud" : "\(total) paired · \(onlineCloud) Cloud"
        }
        return isVi ? "Đã ghép \(total) thiết bị" : "\(total) paired device(s)"
    }

    func friendlyError(_ raw: String) -> String {
        let lower = raw.lowercased()
        if lower.contains("401") || lower.contains("invalid email") || lower.contains("invalid credentials") || lower.contains("unauthorized") {
            return isVi ? "Email hoặc mật khẩu không đúng." : "Incorrect email or password."
        }
        if lower.contains("409") || lower.contains("already exists") || lower.contains("in use") {
            return isVi ? "Email này đã được đăng ký." : "This email is already registered."
        }
        if lower.contains("password") && lower.contains("short") {
            return isVi ? "Mật khẩu cần ít nhất 6 ký tự." : "Password must be at least 6 characters."
        }
        if lower.contains("network") || lower.contains("dns") || lower.contains("timed out") || lower.contains("connect") {
            return isVi ? "Không thể kết nối máy chủ. Kiểm tra mạng và thử lại." : "Cannot reach sync server. Check your connection and try again."
        }
        if lower.contains("too large") || lower.contains("limit") {
            return isVi
                ? "File > 24 MiB cần cùng mạng Wi-Fi (LAN) — Cloud giới hạn 24 MiB."
                : "Files over 24 MiB require the same Wi-Fi (LAN) — Cloud is limited to 24 MiB."
        }
        if lower.contains("no peer") || lower.contains("no paired") {
            return isVi ? "Chưa có thiết bị nào được ghép." : "No paired devices yet."
        }
        return isVi ? "Thao tác chưa thành công. Vui lòng thử lại." : "Action failed. Please try again."
    }
}

// MARK: - Models

struct AccountStatus {
    var configured = false
    var signedIn = false
    var unlocked = false
    var hasVault = false
    var email: String?
    var provider: String?
    var serverURL = ""
    var syncMode = "auto"
    var relayStatus = "disabled"
    var onlineDevices: [String] = []
    var biometricEnabled = false
}

enum ClipboardItemKind: String {
    case text
    case url
    case handoff
    case image
    case video
    case file

    var badge: String {
        switch self {
        case .text: return "TEXT"
        case .url: return "LINK"
        case .handoff: return "HANDOFF"
        case .image: return "IMAGE"
        case .video: return "VIDEO"
        case .file: return "FILE"
        }
    }

    var systemImage: String {
        switch self {
        case .text: return "doc.text.fill"
        case .url: return "link"
        case .handoff: return "arrow.up.right.square.fill"
        case .image: return "photo.fill"
        case .video: return "play.rectangle.fill"
        case .file: return "doc.fill"
        }
    }
}

struct ClipboardItem: Identifiable {
    let id: String
    let kind: ClipboardItemKind
    let direction: String // "in" or "out"
    let timestamp: Date
    let text: String?
    let filename: String?
    let fileURL: URL?
    let imageData: Data?
    let byteSize: Int
    var thumbnail: UIImage?

    var displayTitle: String {
        switch kind {
        case .image:
            return "Image · \(formatBytes(byteSize))"
        case .video:
            let name = filename ?? "video.mp4"
            return "\(name) · \(formatBytes(byteSize))"
        case .file:
            let name = filename ?? "file.bin"
            return "\(name) · \(formatBytes(byteSize))"
        case .text, .url, .handoff:
            return (text ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }

    var timeString: String {
        let f = DateFormatter()
        f.dateFormat = "HH:mm"
        return f.string(from: timestamp)
    }
}

struct ActiveTransfer: Identifiable, Equatable {
    let id: String
    let direction: String
    let kind: String
    let peerName: String
    let label: String
    let bytesDone: Int64
    let bytesTotal: Int64
    let speedBps: Int64
    let percent: Int
}

struct PeerInfo: Identifiable, Equatable {
    let id: String
    let name: String
    let lanAddr: String?
    let cloudOnline: Bool
}

struct NearbyDevice: Identifiable, Equatable {
    let id: String
    let name: String
    let ip: String
    let paired: Bool
}

func formatBytes(_ bytes: Int) -> String {
    if bytes >= 1_048_576 {
        return String(format: "%.1f MiB", Double(bytes) / 1_048_576.0)
    }
    if bytes >= 1024 {
        return "\(max(1, (bytes + 1023) / 1024)) KiB"
    }
    return "\(bytes) B"
}

func generateVideoThumbnail(url: URL) -> UIImage? {
    let asset = AVAsset(url: url)
    let generator = AVAssetImageGenerator(asset: asset)
    generator.appliesPreferredTrackTransform = true
    generator.maximumSize = CGSize(width: 480, height: 480)
    if let cgImg = try? generator.copyCGImage(at: CMTime(seconds: 0.2, preferredTimescale: 600), actualTime: nil) {
        return UIImage(cgImage: cgImg)
    }
    return nil
}

struct MovieTransferable: Transferable {
    let url: URL
    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(contentType: .movie) { movie in
            SentTransferredFile(movie.url)
        } importing: { received in
            let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first!
                .appendingPathComponent("ICOPY", isDirectory: true)
            try? FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
            let ext = received.file.pathExtension.isEmpty ? "mp4" : received.file.pathExtension
            let dest = caches.appendingPathComponent("pick-\(UUID().uuidString.prefix(8)).\(ext)")
            if FileManager.default.fileExists(atPath: dest.path) {
                try? FileManager.default.removeItem(at: dest)
            }
            try FileManager.default.copyItem(at: received.file, to: dest)
            return Self(url: dest)
        }
    }
}

// MARK: - ViewModel

final class ICopyViewModel: NSObject, ObservableObject, ASWebAuthenticationPresentationContextProviding {
    @Published var account = AccountStatus()
    @Published var peers: [String] = []
    @Published var peerDetails: [PeerInfo] = []
    @Published var activeTransfers: [ActiveTransfer] = []
    @Published var nearbyDevices: [NearbyDevice] = []
    @Published var isScanningLan = false
    @Published var activePin: String?
    @Published var activePinQrPayload: String?
    @Published var pendingPairRequester: String?
    @Published var webShareUrl: String?
    @Published var history: [ClipboardItem] = []
    @Published var identityCode: String = ""
    @Published var identityFingerprint: String = ""
    @Published var toastMessage: String?
    @Published var toastToken = UUID()
    @Published var isBusy = false
    @Published var activeSendCount = 0
    var isSending: Bool { activeSendCount > 0 }
    @Published var showAccountSheet = false
    @Published var showSettingsSheet = false
    @Published var generatedRecoveryKey: String?

    @AppStorage("icopy_lang") var langCode: String = Locale.preferredLanguages.first?.hasPrefix("vi") == true ? "vi" : "en"

    var l10n: ICopyL10n { ICopyL10n(isVi: langCode == "vi") }
    var latestItem: ClipboardItem? { history.first }

    private var bridge: ICopyBridge?
    private let workQueue = DispatchQueue(label: "com.manhg.icopy.ffi", qos: .userInitiated)
    private let sendQueue = DispatchQueue(label: "com.manhg.icopy.send", qos: .userInitiated, attributes: .concurrent)
    private var lastKnownOfferId: String?
    private var seenOfferIds: Set<String> = []
    private var refreshQueued = false
    private var pendingVerifier: String?
    private var pendingProvider: String?
    private var pendingState: String?
    private var pollTimer: Timer?
    private var txTimer: Timer?
    private let cacheDir: URL

    override init() {
        let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ICOPY", isDirectory: true)
        try? FileManager.default.createDirectory(at: caches, withIntermediateDirectories: true)
        self.cacheDir = caches
        super.init()

        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first!
            .appendingPathComponent("ICOPY", isDirectory: true)
        self.bridge = try? ICopyBridge(storeDirectory: base)

        let devName = UIDevice.current.name
        workQueue.async { [weak self] in
            _ = try? self?.bridge?.call(command: "set_device_name", args: ["name": devName])
            if let ident = try? self?.bridge?.call(command: "identity") as? [String: Any] {
                let code = ident["code"] as? String ?? ""
                let fp = ident["fingerprint"] as? String ?? ""
                DispatchQueue.main.async {
                    self?.identityCode = code
                    self?.identityFingerprint = fp
                    self?.bridge?.startLanAdvertising(peerId: fp, name: devName)
                }
            }
        }

        startLanScan()
        refresh()
        pollTimer = Timer.scheduledTimer(withTimeInterval: 1.5, repeats: true) { [weak self] _ in
            self?.refresh()
        }
        txTimer = Timer.scheduledTimer(withTimeInterval: 0.35, repeats: true) { [weak self] _ in
            self?.pollTransfers()
        }
    }

    func pollTransfers() {
        guard let bridge else { return }
        workQueue.async { [weak self] in
            guard let self else { return }
            let raw = (try? bridge.call(command: "transfers") as? [[String: Any]]) ?? []
            let list: [ActiveTransfer] = raw.compactMap { d in
                guard let id = d["id"] as? String else { return nil }
                return ActiveTransfer(
                    id: id,
                    direction: d["direction"] as? String ?? "send",
                    kind: d["kind"] as? String ?? "file",
                    peerName: d["peer_name"] as? String ?? "",
                    label: d["label"] as? String ?? "File",
                    bytesDone: (d["bytes_done"] as? NSNumber)?.int64Value ?? 0,
                    bytesTotal: (d["bytes_total"] as? NSNumber)?.int64Value ?? 0,
                    speedBps: (d["speed_bps"] as? NSNumber)?.int64Value ?? 0,
                    percent: (d["percent"] as? NSNumber)?.intValue ?? 0
                )
            }
            DispatchQueue.main.async {
                if self.activeTransfers != list {
                    self.activeTransfers = list
                }
            }
        }
    }

    func cancelTransfer(id: String) {
        guard let bridge else { return }
        sendQueue.async { [weak self] in
            _ = try? bridge.call(command: "cancel_transfer", args: ["id": id])
            self?.pollTransfers()
        }
    }

    func cancelAllTransfers() {
        let ids = activeTransfers.map(\.id)
        for id in ids {
            cancelTransfer(id: id)
        }
    }

    func toggleLanguage() {
        langCode = (langCode == "vi") ? "en" : "vi"
    }

    func startLanScan() {
        bridge?.stopLanDiscovery()
        bridge?.startLanDiscovery { [weak self] peerId, name, ip in
            DispatchQueue.main.async {
                guard let self else { return }
                let isPaired = self.peers.contains(peerId)
                let item = NearbyDevice(id: peerId, name: name, ip: ip, paired: isPaired)
                if let idx = self.nearbyDevices.firstIndex(where: { $0.id == peerId || $0.ip == ip }) {
                    self.nearbyDevices[idx] = item
                } else {
                    self.nearbyDevices.append(item)
                    self.refresh()
                }
            }
        }
        scanLanDevices()
    }

    func scanLanDevices() {
        guard let bridge else { return }
        DispatchQueue.main.async { self.isScanningLan = true }
        workQueue.async { [weak self] in
            guard let self else { return }
            let raw = (try? bridge.call(command: "scan_lan") as? [[String: Any]]) ?? []
            let scanned: [NearbyDevice] = raw.compactMap { d in
                guard let id = d["id"] as? String,
                      let name = d["name"] as? String,
                      let ip = d["ip"] as? String else { return nil }
                return NearbyDevice(id: id, name: name, ip: ip, paired: d["paired"] as? Bool ?? false)
            }
            DispatchQueue.main.async {
                self.isScanningLan = false
                for dev in scanned {
                    if let idx = self.nearbyDevices.firstIndex(where: { $0.id == dev.id || $0.ip == dev.ip }) {
                        self.nearbyDevices[idx] = dev
                    } else {
                        self.nearbyDevices.append(dev)
                    }
                }
                self.refresh()
            }
        }
    }

    func startWebShare() {
        guard let bridge else { return }
        let clipText = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        workQueue.async { [weak self] in
            var args: [String: Any] = [:]
            if !clipText.isEmpty { args["text"] = clipText }
            if let res = try? bridge.call(command: "web_share_start", args: args) as? [String: Any],
               let url = res["url"] as? String {
                DispatchQueue.main.async {
                    self?.webShareUrl = url
                }
            } else {
                DispatchQueue.main.async {
                    self?.showToast(self?.l10n.isVi == true ? "Không bật được Chia sẻ Web (QR)" : "Could not start Web Share")
                }
            }
        }
    }

    func stopWebShare() {
        guard let bridge else { return }
        webShareUrl = nil
        workQueue.async {
            _ = try? bridge.call(command: "web_share_stop")
        }
        showToast(l10n.isVi ? "Đã tắt Chia sẻ Web (QR)" : "Web Share stopped")
    }

    func startPinSession() {
        guard let bridge else { return }
        workQueue.async { [weak self] in
            if let res = try? bridge.call(command: "pin_start") as? [String: Any],
               let pin = res["pin"] as? String {
                let qr = res["qr_payload"] as? String
                DispatchQueue.main.async {
                    self?.activePin = pin
                    self?.activePinQrPayload = qr
                    self?.showToast(self?.l10n.isVi == true ? "Mã QR & PIN 6 số: \(pin)" : "QR & 6-digit PIN: \(pin)")
                }
            }
        }
    }

    func pairWithQrPayload(_ payload: String) {
        guard let bridge else { return }
        let cleaned = payload.trimmingCharacters(in: .whitespacesAndNewlines)
        guard cleaned.lowercased().hasPrefix("icopy://pair?") else {
            showToast(l10n.isVi ? "Mã QR ghép nối ICOPY không hợp lệ" : "Invalid ICOPY pairing QR code")
            return
        }
        isBusy = true
        showToast(l10n.isVi ? "Đang ghép nối qua mã QR…" : "Pairing via QR code…")
        workQueue.async { [weak self] in
            do {
                let res = try bridge.call(command: "pair_qr", args: ["payload": cleaned]) as? [String: Any]
                let name = res?["name"] as? String ?? "ICOPY"
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.refresh()
                    self.scanLanDevices()
                    self.showToast(self.l10n.isVi ? "Đã ghép nối với \(name)!" : "Paired with \(name)!")
                }
            } catch {
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.showToast(self.l10n.isVi ? "Không ghép được qua QR — hãy kiểm tra mã còn hiệu lực và cùng Wi-Fi" : "QR pairing failed — check code validity and same Wi-Fi")
                }
            }
        }
    }

    func requestDirectPair(ip: String, name: String) {
        guard let bridge else { return }
        let targetLabel = name.isEmpty ? ip : name
        showToast(l10n.isVi ? "Đang chờ \(targetLabel) đồng ý kết nối…" : "Waiting for \(targetLabel) to accept…")
        workQueue.async { [weak self] in
            do {
                let res = try bridge.call(command: "pair_request_direct", args: ["ip": ip]) as? [String: Any]
                let pairedName = res?["name"] as? String ?? targetLabel
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.refresh()
                    self.scanLanDevices()
                    self.showToast(self.l10n.isVi ? "Đã ghép với \(pairedName)!" : "Paired with \(pairedName)!")
                }
            } catch {
                let raw = error.localizedDescription.lowercased()
                DispatchQueue.main.async {
                    guard let self else { return }
                    if raw.contains("declined") {
                        self.showToast(self.l10n.isVi ? "Thiết bị kia đã từ chối kết nối" : "Connection request declined")
                    } else if raw.contains("timed out") {
                        self.showToast(self.l10n.isVi ? "Hết thời gian chờ xác nhận" : "Connection request timed out")
                    } else {
                        self.showToast(self.l10n.isVi ? "Không kết nối được tới máy kia — hãy dùng ghép PIN thủ công" : "Could not reach device — try manual PIN pairing")
                    }
                }
            }
        }
    }

    func respondPairRequest(accept: Bool) {
        guard let bridge else { return }
        pendingPairRequester = nil
        workQueue.async { [weak self] in
            _ = try? bridge.call(command: "pair_respond", args: ["accept": accept])
            if accept {
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) {
                    self?.refresh()
                    self?.scanLanDevices()
                }
            }
        }
    }

    func requestPinOnPeer(ip: String) {
        guard let bridge else { return }
        workQueue.async { [weak self] in
            do {
                _ = try bridge.call(command: "pin_request", args: ["ip": ip])
                DispatchQueue.main.async {
                    self?.showToast(self?.l10n.isVi == true ? "Đã gửi yêu cầu hiện mã 6 số tới \(ip)" : "Requested 6-digit PIN on \(ip)")
                }
            } catch {
                DispatchQueue.main.async {
                    self?.showToast(self?.l10n.isVi == true ? "Nhập mã 6 số hiển thị trên thiết bị kia" : "Enter the 6-digit PIN shown on the other device")
                }
            }
        }
    }

    func pairWithPin(ip: String, pin: String, completion: @escaping (Bool) -> Void) {
        guard let bridge else { completion(false); return }
        let cleanIp = ip.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanPin = pin.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanIp.isEmpty, cleanPin.count == 6 else {
            showToast(l10n.isVi ? "Vui lòng nhập IP và đúng 6 số PIN" : "Enter IP and 6-digit PIN")
            completion(false)
            return
        }
        isBusy = true
        workQueue.async { [weak self] in
            do {
                let res = try bridge.call(command: "pin_pair", args: ["ip": cleanIp, "pin": cleanPin]) as? [String: Any]
                let name = res?["name"] as? String ?? cleanIp
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.refresh()
                    self.scanLanDevices()
                    self.showToast(self.l10n.isVi ? "Đã ghép với \(name)!" : "Paired with \(name)!")
                    completion(true)
                }
            } catch {
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.showToast(self.l10n.isVi ? "Mã PIN không đúng hoặc thiết bị chưa mở mã" : "Invalid PIN or device not ready")
                    completion(false)
                }
            }
        }
    }

    func refresh() {
        guard let bridge else { return }
        workQueue.async { [weak self] in
            guard let self else { return }
            let known = self.lastKnownOfferId
            let peerList = (try? bridge.call(command: "peers") as? [String]) ?? []
            let rawDetails = (try? bridge.call(command: "peer_details") as? [[String: Any]]) ?? []
            let details: [PeerInfo] = rawDetails.compactMap { d in
                guard let id = d["id"] as? String else { return nil }
                return PeerInfo(
                    id: id,
                    name: d["name"] as? String ?? String(id.prefix(8)),
                    lanAddr: d["lan_addr"] as? String,
                    cloudOnline: d["cloud_online"] as? Bool ?? false
                )
            }
            var newAcc = AccountStatus()
            if let st = try? bridge.call(command: "auth_state") as? [String: Any] {
                newAcc = AccountStatus(
                    configured: st["configured"] as? Bool ?? false,
                    signedIn: st["signed_in"] as? Bool ?? false,
                    unlocked: st["unlocked"] as? Bool ?? false,
                    hasVault: st["has_vault"] as? Bool ?? false,
                    email: st["email"] as? String,
                    provider: st["provider"] as? String,
                    serverURL: st["server_url"] as? String ?? "",
                    syncMode: st["sync_mode"] as? String ?? "auto",
                    relayStatus: st["relay_status"] as? String ?? "disabled",
                    onlineDevices: st["online_devices"] as? [String] ?? [],
                    biometricEnabled: st["biometric_unlock_enabled"] as? Bool ?? false
                )
            }

            var latestArgs: [String: Any] = [:]
            if let known { latestArgs["known"] = known }
            var newItem: ClipboardItem?
            if let latest = try? bridge.call(command: "latest", args: latestArgs) as? [String: Any],
               let id = latest["id"] as? String,
               let kindStr = latest["kind"] as? String,
               !self.seenOfferIds.contains(id) {
                self.seenOfferIds.insert(id)
                self.lastKnownOfferId = id
                newItem = self.parseIncomingOffer(id: id, kindStr: kindStr, dict: latest)
            }

            var incomingRequester: String?
            if let pinSt = try? bridge.call(command: "pin_status") as? [String: Any],
               let mode = pinSt["mode"] as? String,
               mode == "approval",
               let reqName = pinSt["requester_name"] as? String {
                incomingRequester = reqName
            }

            DispatchQueue.main.async {
                self.peers = peerList
                self.peerDetails = details
                self.account = newAcc
                self.pendingPairRequester = incomingRequester
                if let newItem {
                    self.prependHistory(newItem)
                    self.showToast(self.l10n.isVi ? "Đã nhận nội dung mới" : "Received new content")
                }
            }
        }
    }

    private func parseIncomingOffer(id: String, kindStr: String, dict: [String: Any]) -> ClipboardItem {
        let kind = ClipboardItemKind(rawValue: kindStr) ?? .text
        switch kind {
        case .image:
            let b64 = dict["value"] as? String ?? ""
            let data = Data(base64Encoded: b64) ?? Data()
            let fileURL = cacheDir.appendingPathComponent("img-\(id.prefix(8)).png")
            try? data.write(to: fileURL)
            let img = UIImage(data: data)
            return ClipboardItem(
                id: id, kind: .image, direction: "in", timestamp: Date(),
                text: nil, filename: "image.png", fileURL: fileURL,
                imageData: data, byteSize: data.count, thumbnail: img
            )
        case .video:
            let filename = dict["filename"] as? String ?? "video.mp4"
            let url: URL
            let size: Int
            if let fp = dict["file_path"] as? String, !fp.isEmpty {
                let src = URL(fileURLWithPath: fp)
                let ext = src.pathExtension.isEmpty ? "mp4" : src.pathExtension
                let dest = cacheDir.appendingPathComponent("vid-\(id.prefix(8)).\(ext)")
                if !FileManager.default.fileExists(atPath: dest.path) {
                    try? FileManager.default.copyItem(at: src, to: dest)
                }
                url = dest
                size = dict["size"] as? Int ?? ((try? FileManager.default.attributesOfItem(atPath: dest.path)[.size] as? Int) ?? 0)
            } else {
                let b64 = dict["value"] as? String ?? ""
                let data = Data(base64Encoded: b64) ?? Data()
                let dest = cacheDir.appendingPathComponent("vid-\(id.prefix(8)).mp4")
                try? data.write(to: dest)
                url = dest
                size = data.count
            }
            let thumb = generateVideoThumbnail(url: url)
            return ClipboardItem(
                id: id, kind: .video, direction: "in", timestamp: Date(),
                text: nil, filename: filename, fileURL: url,
                imageData: nil, byteSize: size, thumbnail: thumb
            )
        case .file:
            let filename = dict["filename"] as? String ?? "file.bin"
            let safeName = filename.replacingOccurrences(of: "/", with: "_")
            let url: URL
            let size: Int
            if let fp = dict["file_path"] as? String, !fp.isEmpty {
                let src = URL(fileURLWithPath: fp)
                let dest = cacheDir.appendingPathComponent("file-\(id.prefix(8))-\(safeName)")
                if !FileManager.default.fileExists(atPath: dest.path) {
                    try? FileManager.default.copyItem(at: src, to: dest)
                }
                url = dest
                size = dict["size"] as? Int ?? ((try? FileManager.default.attributesOfItem(atPath: dest.path)[.size] as? Int) ?? 0)
            } else {
                let b64 = dict["value"] as? String ?? ""
                let data = Data(base64Encoded: b64) ?? Data()
                let dest = cacheDir.appendingPathComponent("file-\(id.prefix(8))-\(safeName)")
                try? data.write(to: dest)
                url = dest
                size = data.count
            }
            return ClipboardItem(
                id: id, kind: .file, direction: "in", timestamp: Date(),
                text: nil, filename: filename, fileURL: url,
                imageData: nil, byteSize: size, thumbnail: nil
            )
        case .text, .url, .handoff:
            let value = dict["value"] as? String ?? ""
            return ClipboardItem(
                id: id, kind: kind, direction: "in", timestamp: Date(),
                text: value, filename: nil, fileURL: nil,
                imageData: nil, byteSize: value.utf8.count, thumbnail: nil
            )
        }
    }

    private func prependHistory(_ item: ClipboardItem) {
        history.removeAll { $0.id == item.id }
        history.insert(item, at: 0)
        if history.count > 30 {
            history = Array(history.prefix(30))
        }
    }

    func removeHistoryItem(_ item: ClipboardItem) {
        history.removeAll { $0.id == item.id }
    }

    func clearHistory() {
        history.removeAll()
        showToast(l10n.isVi ? "Đã xóa lịch sử" : "History cleared")
    }

    // MARK: - Sending Content

    func sendCurrentClipboard() {
        let pb = UIPasteboard.general
        if let image = pb.image, let data = image.jpegData(compressionQuality: 0.92) ?? image.pngData() {
            sendImageData(data)
            return
        }
        if let url = pb.url {
            sendTextToAllPeers(url.absoluteString)
            return
        }
        if let text = pb.string, !text.isEmpty {
            sendTextToAllPeers(text)
            return
        }
        showToast(l10n.isVi ? "Clipboard đang trống" : "Clipboard is empty")
    }

    private func fanOutSend(peers: [String], makeArgs: @escaping (String) -> [String: Any], completion: @escaping (Int) -> Void) {
        guard let bridge else { completion(0); return }
        let group = DispatchGroup()
        let lock = NSLock()
        var sentCount = 0
        for peer in peers {
            group.enter()
            sendQueue.async {
                if (try? bridge.call(command: "send", args: makeArgs(peer))) != nil {
                    lock.lock()
                    sentCount += 1
                    lock.unlock()
                }
                group.leave()
            }
        }
        group.notify(queue: .main) {
            completion(sentCount)
        }
    }

    func sendTextToAllPeers(_ text: String) {
        guard !text.isEmpty else { return }
        let targetPeers = peers
        guard !targetPeers.isEmpty else {
            showToast(l10n.isVi ? "Chưa ghép thiết bị nào" : "No paired devices yet")
            return
        }
        activeSendCount += 1
        let kind: ClipboardItemKind = (text.hasPrefix("http://") || text.hasPrefix("https://")) ? .url : .text
        let item = ClipboardItem(
            id: UUID().uuidString, kind: kind, direction: "out", timestamp: Date(),
            text: text, filename: nil, fileURL: nil,
            imageData: nil, byteSize: text.utf8.count, thumbnail: nil
        )
        prependHistory(item)
        fanOutSend(peers: targetPeers, makeArgs: { ["peer": $0, "text": text] }) { [weak self] sentCount in
            guard let self else { return }
            self.activeSendCount = max(0, self.activeSendCount - 1)
            if sentCount > 0 {
                self.showToast(self.l10n.isVi ? "Đã gửi tới \(sentCount) thiết bị" : "Sent to \(sentCount) device(s)")
            } else {
                self.showToast(self.l10n.isVi ? "Không thể gửi tới thiết bị đích" : "Could not deliver to paired devices")
            }
        }
    }

    func sendImageData(_ data: Data) {
        let targetPeers = peers
        guard !targetPeers.isEmpty else {
            showToast(l10n.isVi ? "Chưa ghép thiết bị nào" : "No paired devices yet")
            return
        }
        guard data.count <= 24 * 1024 * 1024 else {
            showToast(l10n.isVi ? "Ảnh vượt quá 24 MiB" : "Image exceeds 24 MiB limit")
            return
        }
        activeSendCount += 1
        let id = UUID().uuidString
        let fileURL = cacheDir.appendingPathComponent("out-img-\(id.prefix(8)).jpg")
        try? data.write(to: fileURL)
        let img = UIImage(data: data)
        let item = ClipboardItem(
            id: id, kind: .image, direction: "out", timestamp: Date(),
            text: nil, filename: "image.jpg", fileURL: fileURL,
            imageData: data, byteSize: data.count, thumbnail: img
        )
        prependHistory(item)
        sendQueue.async { [weak self] in
            guard let self else { return }
            let b64 = data.base64EncodedString()
            self.fanOutSend(peers: targetPeers, makeArgs: { ["peer": $0, "image": b64] }) { sentCount in
                self.activeSendCount = max(0, self.activeSendCount - 1)
                self.showToast(sentCount > 0
                    ? (self.l10n.isVi ? "Đã gửi ảnh tới \(sentCount) thiết bị" : "Sent image to \(sentCount) device(s)")
                    : (self.l10n.isVi ? "Không thể gửi ảnh" : "Failed to send image"))
            }
        }
    }

    func sendFileAtURL(_ sourceURL: URL, forceVideo: Bool = false) {
        let targetPeers = peers
        guard !targetPeers.isEmpty else {
            showToast(l10n.isVi ? "Chưa ghép thiết bị nào" : "No paired devices yet")
            return
        }
        activeSendCount += 1
        sendQueue.async { [weak self] in
            guard let self else { return }
            let accessed = sourceURL.startAccessingSecurityScopedResource()
            defer { if accessed { sourceURL.stopAccessingSecurityScopedResource() } }

            let filename = sourceURL.lastPathComponent.isEmpty ? "file.bin" : sourceURL.lastPathComponent
            let ext = sourceURL.pathExtension.lowercased()
            let dest = self.cacheDir.appendingPathComponent("out-\(UUID().uuidString.prefix(8))-\(filename)")
            do {
                if sourceURL.path != dest.path {
                    if FileManager.default.fileExists(atPath: dest.path) {
                        try FileManager.default.removeItem(at: dest)
                    }
                    try FileManager.default.copyItem(at: sourceURL, to: dest)
                }
                let size = (try? FileManager.default.attributesOfItem(atPath: dest.path)[.size] as? Int) ?? 0
                if self.account.syncMode == "cloud_only" && size > 24 * 1024 * 1024 {
                    DispatchQueue.main.async {
                        self.activeSendCount = max(0, self.activeSendCount - 1)
                        self.showToast(self.l10n.isVi
                            ? "Chế độ Chỉ Cloud giới hạn 24 MiB. Chuyển sang Tự động hoặc Chỉ LAN để gửi file nặng không giới hạn."
                            : "Cloud-only mode is limited to 24 MiB. Switch to Auto or LAN-only for unlimited files.")
                    }
                    return
                }
                let isImage = ["png", "jpg", "jpeg", "webp", "gif", "heic"].contains(ext) && !forceVideo
                if isImage, let data = try? Data(contentsOf: dest) {
                    DispatchQueue.main.async {
                        self.activeSendCount = max(0, self.activeSendCount - 1)
                        self.sendImageData(data)
                    }
                    return
                }
                let isVideo = forceVideo || ["mp4", "mov", "m4v", "webm", "mkv"].contains(ext)
                let kindStr = isVideo ? "video" : "file"
                let thumb = isVideo ? generateVideoThumbnail(url: dest) : nil
                let item = ClipboardItem(
                    id: UUID().uuidString, kind: isVideo ? .video : .file, direction: "out", timestamp: Date(),
                    text: nil, filename: filename, fileURL: dest,
                    imageData: nil, byteSize: size, thumbnail: thumb
                )
                DispatchQueue.main.async { self.prependHistory(item) }

                self.fanOutSend(peers: targetPeers, makeArgs: { peer in
                    [
                        "peer": peer,
                        "kind": kindStr,
                        "file_path": dest.path,
                        "filename": filename,
                    ]
                }) { sentCount in
                    self.activeSendCount = max(0, self.activeSendCount - 1)
                    self.showToast(sentCount > 0
                        ? (self.l10n.isVi ? "Đã gửi \(filename) tới \(sentCount) máy" : "Sent \(filename) to \(sentCount) device(s)")
                        : (self.l10n.isVi ? "Không thể gửi tệp" : "Failed to send file"))
                }
            } catch {
                DispatchQueue.main.async {
                    self.activeSendCount = max(0, self.activeSendCount - 1)
                    self.showToast(self.l10n.friendlyError(error.localizedDescription))
                }
            }
        }
    }

    func copyItemToClipboard(_ item: ClipboardItem) {
        switch item.kind {
        case .text, .url, .handoff:
            if let text = item.text {
                UIPasteboard.general.string = text
                showToast(l10n.isVi ? "Đã sao chép vào clipboard" : "Copied to clipboard")
            }
        case .image:
            if let data = item.imageData, let img = UIImage(data: data) {
                UIPasteboard.general.image = img
                showToast(l10n.isVi ? "Đã sao chép ảnh vào clipboard" : "Copied image to clipboard")
            }
        case .video, .file:
            if let url = item.fileURL, let data = try? Data(contentsOf: url) {
                let uti = UTType(filenameExtension: url.pathExtension)?.identifier ?? UTType.data.identifier
                UIPasteboard.general.setData(data, forPasteboardType: uti)
                showToast(l10n.isVi ? "Đã sao chép tệp" : "Copied file")
            }
        }
    }

    // MARK: - Pairing & Peers

    func pairManual(code: String, fingerprint: String) {
        guard let bridge else { return }
        let c = code.trimmingCharacters(in: .whitespacesAndNewlines)
        let f = fingerprint.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !c.isEmpty, !f.isEmpty else { return }
        workQueue.async { [weak self] in
            do {
                _ = try bridge.call(command: "pair", args: ["code": c, "fingerprint": f])
                DispatchQueue.main.async {
                    self?.refresh()
                    self?.showToast(self?.l10n.isVi == true ? "Đã ghép thiết bị thành công" : "Device paired successfully")
                }
            } catch {
                DispatchQueue.main.async {
                    self?.showToast(self?.l10n.friendlyError(error.localizedDescription) ?? "")
                }
            }
        }
    }

    func revokePeer(_ peer: String) {
        guard let bridge else { return }
        workQueue.async { [weak self] in
            _ = try? bridge.call(command: "revoke", args: ["peer": peer])
            DispatchQueue.main.async {
                self?.refresh()
                self?.showToast(self?.l10n.isVi == true ? "Đã gỡ thiết bị" : "Device revoked")
            }
        }
    }

    // MARK: - Cloud Account Auth

    func loginWithPassword(email: String, password: String, completion: @escaping (Bool) -> Void) {
        guard let bridge else { completion(false); return }
        isBusy = true
        workQueue.async { [weak self] in
            do {
                _ = try bridge.call(command: "auth_password_login", args: ["email": email, "password": password])
                _ = try? bridge.call(command: "auth_sync_devices")
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.refresh()
                    self.showToast(self.l10n.isVi ? "Đăng nhập thành công!" : "Signed in successfully!")
                    completion(true)
                }
            } catch {
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.showToast(self.l10n.friendlyError(error.localizedDescription))
                    completion(false)
                }
            }
        }
    }

    func registerWithPassword(email: String, password: String, completion: @escaping (Bool) -> Void) {
        guard let bridge else { completion(false); return }
        isBusy = true
        workQueue.async { [weak self] in
            do {
                _ = try bridge.call(command: "auth_register", args: ["email": email, "password": password])
                _ = try? bridge.call(command: "auth_sync_devices")
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.refresh()
                    self.showToast(self.l10n.isVi ? "Tạo tài khoản thành công!" : "Account created successfully!")
                    completion(true)
                }
            } catch {
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.showToast(self.l10n.friendlyError(error.localizedDescription))
                    completion(false)
                }
            }
        }
    }

    func syncCloudDevices() {
        guard let bridge else { return }
        isBusy = true
        workQueue.async { [weak self] in
            do {
                _ = try bridge.call(command: "auth_sync_devices")
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.refresh()
                    self.showToast(self.l10n.isVi ? "Đã đồng bộ danh sách thiết bị" : "Devices synced")
                }
            } catch {
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.isBusy = false
                    self.showToast(self.l10n.friendlyError(error.localizedDescription))
                }
            }
        }
    }

    func startOAuth(provider: String) {
        guard let bridge else { return }
        do {
            guard let info = try bridge.call(
                command: "auth_start",
                args: ["provider": provider, "redirect_uri": "icopy://auth/callback"]
            ) as? [String: Any],
                  let urlStr = info["authorize_url"] as? String,
                  let url = URL(string: urlStr) else { return }
            pendingVerifier = info["code_verifier"] as? String
            pendingState = info["state"] as? String
            pendingProvider = provider

            let session = ASWebAuthenticationSession(url: url, callbackURLScheme: "icopy") { [weak self] callbackURL, error in
                DispatchQueue.main.async {
                    if let callbackURL {
                        self?.handleOAuthCallback(url: callbackURL)
                    } else if let error {
                        self?.showToast(self?.l10n.friendlyError(error.localizedDescription) ?? "")
                    }
                }
            }
            session.presentationContextProvider = self
            session.prefersEphemeralWebBrowserSession = false
            session.start()
        } catch {
            showToast(l10n.friendlyError(error.localizedDescription))
        }
    }

    func handleOAuthCallback(url: URL) {
        guard let comps = URLComponents(url: url, resolvingAgainstBaseURL: false),
              let code = comps.queryItems?.first(where: { $0.name == "code" })?.value,
              let state = comps.queryItems?.first(where: { $0.name == "state" })?.value,
              state == pendingState,
              let verifier = pendingVerifier,
              let provider = pendingProvider,
              let bridge else { return }
        workQueue.async { [weak self] in
            do {
                _ = try bridge.call(command: "auth_exchange", args: [
                    "provider": provider,
                    "code": code,
                    "code_verifier": verifier,
                ])
                DispatchQueue.main.async { self?.refresh() }
            } catch {
                DispatchQueue.main.async {
                    self?.showToast(self?.l10n.friendlyError(error.localizedDescription) ?? "")
                }
            }
        }
    }

    func setupVault(passphrase: String?, enableBiometric: Bool) {
        guard let bridge else { return }
        do {
            var args: [String: Any] = [:]
            if let passphrase, !passphrase.isEmpty { args["passphrase"] = passphrase }
            if let res = try bridge.call(command: "auth_setup_vault", args: args) as? [String: Any],
               let rk = res["recovery_key"] as? String {
                generatedRecoveryKey = rk
            }
            if enableBiometric, BiometricKeychain.availableBiometry() != .none,
               let exp = try bridge.call(command: "auth_export_amk_for_biometric") as? [String: Any],
               let amk = exp["amk_b64"] as? String {
                try BiometricKeychain.saveAmk(amk)
            }
            refresh()
        } catch {
            showToast(l10n.friendlyError(error.localizedDescription))
        }
    }

    func unlockWithBiometrics() {
        guard let bridge else { return }
        let kind = BiometricKeychain.availableBiometry()
        do {
            let amk = try BiometricKeychain.loadAmk(promptReason: l10n.isVi
                ? "Mở khóa đồng bộ ICOPY bằng \(kind.displayName)"
                : "Unlock ICOPY E2EE sync with \(kind.displayName)")
            _ = try bridge.call(command: "auth_unlock_with_amk", args: ["amk_b64": amk])
            refresh()
            showToast(l10n.isVi ? "Đã mở khóa bằng \(kind.displayName)" : "Unlocked with \(kind.displayName)")
        } catch {
            showToast(l10n.friendlyError(error.localizedDescription))
        }
    }

    func unlockWithCredentials(passphrase: String?, recoveryKey: String?, saveBiometric: Bool) {
        guard let bridge else { return }
        do {
            var args: [String: Any] = [:]
            if let passphrase, !passphrase.isEmpty { args["passphrase"] = passphrase }
            if let recoveryKey, !recoveryKey.isEmpty { args["recovery_key"] = recoveryKey }
            _ = try bridge.call(command: "auth_unlock", args: args)
            if saveBiometric, BiometricKeychain.availableBiometry() != .none,
               let exp = try bridge.call(command: "auth_export_amk_for_biometric") as? [String: Any],
               let amk = exp["amk_b64"] as? String {
                try BiometricKeychain.saveAmk(amk)
            }
            refresh()
            showToast(l10n.isVi ? "Đã mở khóa & tự động ghép thiết bị" : "Unlocked & devices auto-paired")
        } catch {
            showToast(l10n.friendlyError(error.localizedDescription))
        }
    }

    func setSyncMode(_ mode: String) {
        workQueue.async { [weak self] in
            _ = try? self?.bridge?.call(command: "auth_set_sync_mode", args: ["sync_mode": mode])
            DispatchQueue.main.async { self?.refresh() }
        }
    }

    func logout() {
        BiometricKeychain.deleteAmk()
        workQueue.async { [weak self] in
            _ = try? self?.bridge?.call(command: "auth_logout")
            DispatchQueue.main.async {
                self?.refresh()
                self?.showToast(self?.l10n.isVi == true ? "Đã đăng xuất" : "Signed out")
            }
        }
    }

    func deleteAccount() {
        BiometricKeychain.deleteAmk()
        workQueue.async { [weak self] in
            _ = try? self?.bridge?.call(command: "delete_account")
            DispatchQueue.main.async {
                self?.refresh()
                self?.showToast(self?.l10n.isVi == true ? "Đã xóa tài khoản vĩnh viễn" : "Account permanently deleted")
            }
        }
    }

    func showToast(_ message: String) {
        guard !message.isEmpty else { return }
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            let token = UUID()
            self.toastToken = token
            withAnimation(.spring(response: 0.25, dampingFraction: 0.85)) {
                self.toastMessage = message
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { [weak self] in
                guard let self, self.toastToken == token else { return }
                withAnimation(.easeOut(duration: 0.22)) {
                    self.toastMessage = nil
                }
            }
        }
    }

    func dismissToast() {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.toastToken = UUID()
            withAnimation(.easeOut(duration: 0.2)) {
                self.toastMessage = nil
            }
        }
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap { $0.windows }
            .first { $0.isKeyWindow } ?? ASPresentationAnchor()
    }
}

// MARK: - Main ContentView (1:1 Android Frosted-Glass Layout)

struct ContentView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.openURL) private var openURL

    @State private var showSendPickerDialog = false
    @State private var showPhotoPicker = false
    @State private var showFileImporter = false
    @State private var selectedPhotoItems: [PhotosPickerItem] = []

    @State private var previewItem: ClipboardItem?
    @State private var shareItems: [Any]?
    @State private var showMainWebShareSheet = false

    private var t: ICopyL10n { model.l10n }

    var body: some View {
        ZStack(alignment: .bottom) {
            backgroundLayer

            VStack(spacing: 0) {
                ScrollView(showsIndicators: false) {
                    VStack(spacing: 14) {
                        topBar
                        heroSection
                        if !model.activeTransfers.isEmpty {
                            transferProgressCard
                        }
                        latestClipboardCard
                        recentHistoryCard
                    }
                    .padding(.horizontal, 16)
                    .padding(.top, 8)
                    .padding(.bottom, 16)
                }

                // Bottom-pinned capability chips + divider + footer (1:1 Pixel 7 layout)
                VStack(spacing: 12) {
                    capabilityChips
                    Divider().background(ICopyTheme.cardBorder)
                    footerBar
                }
                .padding(.horizontal, 16)
                .padding(.top, 8)
                .padding(.bottom, 10)
                .background(ICopyTheme.bg.opacity(0.96))
            }

            if let toast = model.toastMessage {
                Text(toast)
                    .id(model.toastToken)
                    .font(.subheadline.weight(.medium))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 18)
                    .padding(.vertical, 11)
                    .background(ICopyTheme.ink.opacity(0.92), in: Capsule())
                    .shadow(color: .black.opacity(0.16), radius: 10, y: 4)
                    .padding(.bottom, 22)
                    .zIndex(999)
                    .onTapGesture {
                        model.dismissToast()
                    }
                    .transition(.move(edge: .bottom).combined(with: .opacity))
            }
        }
        .preferredColorScheme(.light)
        .alert(
            t.isVi ? "Yêu cầu kết nối" : "Connection Request",
            isPresented: Binding(
                get: { model.pendingPairRequester != nil },
                set: { if !$0 { model.respondPairRequest(accept: false) } }
            )
        ) {
            Button(t.isVi ? "Từ chối" : "Decline", role: .cancel) {
                model.respondPairRequest(accept: false)
            }
            Button(t.isVi ? "Đồng ý" : "Accept") {
                model.respondPairRequest(accept: true)
            }
        } message: {
            let requester = model.pendingPairRequester ?? ""
            Text(t.isVi
                ? "\(requester) đang muốn ghép nối với máy này. Đồng ý kết nối không?"
                : "\(requester) wants to pair with this device. Accept connection?")
        }
        .confirmationDialog(t.sendMediaFile, isPresented: $showSendPickerDialog, titleVisibility: .visible) {
            Button(t.pickPhotoVideo) { showPhotoPicker = true }
            Button(t.pickAnyFile) { showFileImporter = true }
            Button(t.cancel, role: .cancel) {}
        }
        .photosPicker(isPresented: $showPhotoPicker, selection: $selectedPhotoItems, maxSelectionCount: 10, matching: .any(of: [.images, .videos]))
        .onChange(of: selectedPhotoItems) { newItems in
            guard !newItems.isEmpty else { return }
            let picked = newItems
            selectedPhotoItems = []
            for item in picked {
                Task {
                    if let movie = try? await item.loadTransferable(type: MovieTransferable.self) {
                        await MainActor.run {
                            model.sendFileAtURL(movie.url, forceVideo: true)
                        }
                    } else if let data = try? await item.loadTransferable(type: Data.self) {
                        await MainActor.run {
                            model.sendImageData(data)
                        }
                    }
                }
            }
        }
        .fileImporter(isPresented: $showFileImporter, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result {
                for url in urls {
                    model.sendFileAtURL(url)
                }
            }
        }
        .sheet(isPresented: $model.showAccountSheet) {
            AccountSheetView(model: model)
        }
        .sheet(isPresented: $model.showSettingsSheet) {
            SettingsSheetView(model: model)
        }
        .fullScreenCover(item: $previewItem) { item in
            switch item.kind {
            case .image:
                ZoomableImageSheet(item: item, l10n: t, onCopy: { model.copyItemToClipboard(item) }, onShare: { presentShare(for: item) })
            case .video:
                VideoPlayerSheet(item: item, l10n: t, onShare: { presentShare(for: item) })
            default:
                TextOrFilePreviewSheet(item: item, l10n: t, onCopy: { model.copyItemToClipboard(item) }, onShare: { presentShare(for: item) })
            }
        }
        .sheet(isPresented: Binding(get: { shareItems != nil }, set: { if !$0 { shareItems = nil } })) {
            if let shareItems {
                ShareSheet(items: shareItems)
            }
        }
    }

    // MARK: - Background

    private var backgroundLayer: some View {
        ZStack {
            ICopyTheme.bg.ignoresSafeArea()
            RadialGradient(
                colors: [ICopyTheme.primary.opacity(0.08), .clear],
                center: .topLeading,
                startRadius: 10,
                endRadius: 340
            ).ignoresSafeArea()
            RadialGradient(
                colors: [ICopyTheme.emerald.opacity(0.08), .clear],
                center: .bottomTrailing,
                startRadius: 10,
                endRadius: 360
            ).ignoresSafeArea()
        }
    }

    // MARK: - Top Bar (1:1 Pixel 7)

    private var topBar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 10) {
                ZStack {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(ICopyTheme.brandGradient)
                        .frame(width: 40, height: 40)
                        .shadow(color: ICopyTheme.primary.opacity(0.22), radius: 6, y: 2)
                    Image(systemName: "link")
                        .font(.system(size: 18, weight: .bold))
                        .foregroundStyle(.white)
                }
                Text("ICOPY")
                    .font(.system(size: 22, weight: .heavy, design: .rounded))
                    .foregroundStyle(ICopyTheme.ink)
            }

            Spacer()

            if model.account.configured {
                Button {
                    model.showAccountSheet = true
                } label: {
                    if model.account.signedIn {
                        let connected = model.account.relayStatus == "connected"
                        HStack(spacing: 6) {
                            Image(systemName: "icloud")
                                .font(.system(size: 13.5, weight: .semibold))
                            Text(connected ? t.cloudConnected : t.cloudConnecting)
                                .font(.system(size: 13.5, weight: .bold))
                        }
                        .foregroundStyle(connected ? ICopyTheme.emeraldText : Color.orange)
                        .padding(.horizontal, 13)
                        .padding(.vertical, 8)
                        .background(connected ? ICopyTheme.emeraldSoft : Color.orange.opacity(0.08), in: Capsule())
                        .overlay(Capsule().stroke(connected ? ICopyTheme.emerald.opacity(0.6) : Color.orange.opacity(0.45), lineWidth: 1.2))
                    } else {
                        HStack(spacing: 6) {
                            Image(systemName: "person.circle")
                                .font(.system(size: 14, weight: .semibold))
                            Text(t.signIn)
                                .font(.system(size: 13.5, weight: .semibold))
                        }
                        .foregroundStyle(ICopyTheme.ink)
                        .padding(.horizontal, 13)
                        .padding(.vertical, 8)
                        .background(Color.white, in: Capsule())
                        .overlay(Capsule().stroke(ICopyTheme.cardBorder, lineWidth: 1))
                    }
                }
                .buttonStyle(.plain)
            }

            Button {
                model.toggleLanguage()
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "globe")
                        .font(.system(size: 13, weight: .semibold))
                    Text(t.isVi ? "VI · EN" : "EN · VI")
                        .font(.system(size: 13, weight: .bold))
                }
                .foregroundStyle(ICopyTheme.ink)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(Color.white, in: Capsule())
                .overlay(Capsule().stroke(ICopyTheme.cardBorder, lineWidth: 1))
            }
            .buttonStyle(.plain)
        }
    }

    // MARK: - Hero Section (Compact 3-line Pixel 7 Parity)

    private var heroSection: some View {
        VStack(spacing: 7) {
            Text(t.heroTitle)
                .font(.system(size: 24, weight: .heavy, design: .rounded))
                .foregroundStyle(ICopyTheme.ink)
                .lineLimit(1)
                .minimumScaleFactor(0.75)

            Text(t.heroDevices)
                .font(.system(size: 12))
                .foregroundStyle(ICopyTheme.muted)
                .lineLimit(1)
                .minimumScaleFactor(0.72)

            statusPill
                .padding(.top, 2)
        }
        .padding(.vertical, 2)
    }

    private var statusPill: some View {
        let (dotColor, bg, border, textColor, label): (Color, Color, Color, Color, String) = {
            if model.isSending {
                return (ICopyTheme.primary, ICopyTheme.primarySoft, ICopyTheme.primary.opacity(0.25), ICopyTheme.primary, t.statusSending)
            }
            if model.account.signedIn && model.account.relayStatus == "connected" {
                return (ICopyTheme.emerald, ICopyTheme.emeraldSoft, ICopyTheme.emeraldBorder, ICopyTheme.emeraldText, t.statusCloudLive)
            }
            if model.account.signedIn && model.account.relayStatus != "disabled" {
                return (.orange, Color.orange.opacity(0.1), Color.orange.opacity(0.3), .orange, t.statusCloudWait)
            }
            if model.peers.isEmpty {
                return (ICopyTheme.muted, ICopyTheme.chipBg, ICopyTheme.cardBorder, ICopyTheme.muted, t.statusNoPeers)
            }
            return (ICopyTheme.emerald, ICopyTheme.emeraldSoft, ICopyTheme.emeraldBorder, ICopyTheme.emeraldText, t.statusReady)
        }()

        return HStack(spacing: 7) {
            Circle()
                .fill(dotColor)
                .frame(width: 8, height: 8)
            Text(label)
                .font(.system(size: 12.5, weight: .semibold))
                .foregroundStyle(textColor)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 7)
        .background(bg, in: Capsule())
        .overlay(Capsule().stroke(border, lineWidth: 1))
    }

    // MARK: - Active Transfers Progress Card (1:1 Mac / Android Parity)

    private var transferProgressCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text(t.isVi
                     ? "Đang truyền \(model.activeTransfers.count) tác vụ"
                     : "Transferring \(model.activeTransfers.count) job(s)")
                    .font(.system(size: 12.5, weight: .bold))
                    .foregroundStyle(ICopyTheme.muted)
                Spacer()
                Button {
                    model.cancelAllTransfers()
                } label: {
                    Label(t.isVi ? "Hủy tất cả" : "Cancel all", systemImage: "xmark")
                        .font(.system(size: 12, weight: .bold))
                        .foregroundStyle(ICopyTheme.danger)
                }
                .buttonStyle(.plain)
            }

            Divider().background(ICopyTheme.cardBorder)

            VStack(spacing: 10) {
                ForEach(model.activeTransfers) { tx in
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 6) {
                            let arrow = tx.direction == "recv" ? "↓" : "↑"
                            let speedStr = tx.speedBps > 0
                                ? String(format: " · %.1f MB/s", Double(tx.speedBps) / 1_000_000.0)
                                : ""
                            Text(arrow)
                                .font(.system(size: 13, weight: .heavy))
                                .foregroundStyle(tx.direction == "recv" ? ICopyTheme.emeraldText : ICopyTheme.primary)
                            if !tx.peerName.isEmpty {
                                Text(tx.peerName)
                                    .font(.system(size: 11, weight: .bold))
                                    .foregroundStyle(tx.direction == "recv" ? ICopyTheme.emeraldText : ICopyTheme.primary)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 2)
                                    .background(tx.direction == "recv" ? ICopyTheme.emeraldSoft : ICopyTheme.primarySoft, in: Capsule())
                            }
                            Text("\(tx.label) · \(formatBytes(Int(tx.bytesDone))) / \(formatBytes(Int(tx.bytesTotal)))\(speedStr)")
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(ICopyTheme.ink)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            Spacer(minLength: 4)
                            Text("\(tx.percent)%")
                                .font(.system(size: 12, weight: .heavy, design: .monospaced))
                                .foregroundStyle(ICopyTheme.primary)
                            Button {
                                model.cancelTransfer(id: tx.id)
                            } label: {
                                Label(t.cancel, systemImage: "xmark")
                                    .font(.system(size: 11.5, weight: .bold))
                                    .foregroundStyle(ICopyTheme.danger)
                            }
                            .buttonStyle(.plain)
                        }

                        GeometryReader { geo in
                            ZStack(alignment: .leading) {
                                Capsule()
                                    .fill(ICopyTheme.chipBg)
                                    .frame(height: 7)
                                Capsule()
                                    .fill(ICopyTheme.brandGradient)
                                    .frame(
                                        width: max(6, geo.size.width * CGFloat(min(100, max(0, tx.percent))) / 100.0),
                                        height: 7
                                    )
                                    .animation(.easeOut(duration: 0.2), value: tx.percent)
                            }
                        }
                        .frame(height: 7)
                    }
                }
            }
        }
        .padding(14)
        .background(ICopyTheme.card, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
        .shadow(color: ICopyTheme.ink.opacity(0.04), radius: 8, y: 3)
    }

    // MARK: - Latest Clipboard Card (1:1 Pixel 7)

    private var latestClipboardCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(t.latestTitle)
                .font(.system(size: 12, weight: .bold))
                .tracking(0.6)
                .foregroundStyle(ICopyTheme.muted)

            if let item = model.latestItem {
                latestContentPreview(item)
            } else {
                Text(t.emptyLatest)
                    .font(.system(size: 14.5))
                    .foregroundStyle(ICopyTheme.muted)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 14)
                    .padding(.vertical, 13)
                    .background(ICopyTheme.chipBg, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
            }

            // Copy (soft gray) & Open/Share (solid blue) — 1:1 Pixel 7
            HStack(spacing: 10) {
                Button {
                    if let item = model.latestItem {
                        model.copyItemToClipboard(item)
                    }
                } label: {
                    Label(t.copy, systemImage: "doc.on.doc")
                        .font(.system(size: 14.5, weight: .bold))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 12)
                        .background(ICopyTheme.chipBg, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                        .foregroundStyle(ICopyTheme.ink)
                }
                .disabled(model.latestItem == nil)
                .opacity(model.latestItem == nil ? 0.55 : 1)

                Button {
                    if let item = model.latestItem {
                        openOrShare(item)
                    }
                } label: {
                    Label(t.openOrShare, systemImage: "square.and.arrow.up")
                        .font(.system(size: 14.5, weight: .bold))
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 12)
                        .background(ICopyTheme.primary, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                        .foregroundStyle(.white)
                }
                .disabled(model.latestItem == nil)
                .opacity(model.latestItem == nil ? 0.55 : 1)
            }

            // Primary Gradient: Send Clipboard Now
            Button {
                model.sendCurrentClipboard()
            } label: {
                HStack(spacing: 8) {
                    if model.isSending {
                        ProgressView().tint(.white)
                    } else {
                        Image(systemName: "paperplane")
                    }
                    Text(t.sendClipboard)
                }
                .font(.system(size: 15, weight: .bold))
                .foregroundStyle(.white)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 13.5)
                .background(
                    LinearGradient(
                        colors: [Color(red: 0.231, green: 0.510, blue: 0.965), ICopyTheme.emerald],
                        startPoint: .leading,
                        endPoint: .trailing
                    ),
                    in: RoundedRectangle(cornerRadius: 14, style: .continuous)
                )
            }
            .buttonStyle(.plain)

            // Secondary Soft Blue Outline: Send File / Photo / Video
            Button {
                showSendPickerDialog = true
            } label: {
                Label(t.sendMediaFile, systemImage: "paperclip")
                    .font(.system(size: 14.5, weight: .bold))
                    .foregroundStyle(ICopyTheme.primary)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 12.5)
                    .background(ICopyTheme.primarySoft, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .stroke(ICopyTheme.primary.opacity(0.22), lineWidth: 1)
                    )
            }
        }
        .padding(16)
        .background(ICopyTheme.card, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
        .shadow(color: ICopyTheme.ink.opacity(0.05), radius: 10, y: 4)
    }

    @ViewBuilder
    private func latestContentPreview(_ item: ClipboardItem) -> some View {
        switch item.kind {
        case .image:
            if let img = item.thumbnail ?? item.imageData.flatMap(UIImage.init(data:)) {
                Button {
                    previewItem = item
                } label: {
                    ZStack(alignment: .bottomTrailing) {
                        Image(uiImage: img)
                            .resizable()
                            .scaledToFit()
                            .frame(maxWidth: .infinity, maxHeight: 220)
                            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                        HStack(spacing: 4) {
                            Image(systemName: "arrow.up.left.and.arrow.down.right")
                            Text(t.isVi ? "Chạm để phóng to" : "Tap to zoom")
                        }
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 10)
                        .padding(.vertical, 5)
                        .background(.black.opacity(0.55), in: Capsule())
                        .padding(8)
                    }
                }
                .buttonStyle(.plain)
            }
        case .video:
            Button {
                previewItem = item
            } label: {
                ZStack {
                    if let thumb = item.thumbnail {
                        Image(uiImage: thumb)
                            .resizable()
                            .scaledToFill()
                            .frame(maxWidth: .infinity, maxHeight: 190)
                            .clipped()
                            .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                    } else {
                        RoundedRectangle(cornerRadius: 14, style: .continuous)
                            .fill(ICopyTheme.ink)
                            .frame(height: 150)
                    }
                    Circle()
                        .fill(.black.opacity(0.55))
                        .frame(width: 54, height: 54)
                        .overlay(
                            Image(systemName: "play.fill")
                                .font(.system(size: 22))
                                .foregroundStyle(.white)
                                .offset(x: 2)
                        )
                    VStack {
                        Spacer()
                        HStack {
                            Text(item.displayTitle)
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(.white)
                                .lineLimit(1)
                            Spacer()
                        }
                        .padding(10)
                        .background(LinearGradient(colors: [.clear, .black.opacity(0.65)], startPoint: .top, endPoint: .bottom))
                    }
                    .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                }
                .frame(maxWidth: .infinity, maxHeight: 190)
            }
            .buttonStyle(.plain)
        case .file:
            Button {
                previewItem = item
            } label: {
                HStack(spacing: 12) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .fill(ICopyTheme.primarySoft)
                            .frame(width: 48, height: 48)
                        Image(systemName: "doc.fill")
                            .font(.system(size: 22))
                            .foregroundStyle(ICopyTheme.primary)
                    }
                    VStack(alignment: .leading, spacing: 3) {
                        Text(item.filename ?? "file.bin")
                            .font(.system(size: 14.5, weight: .semibold))
                            .foregroundStyle(ICopyTheme.ink)
                            .lineLimit(2)
                        Text(formatBytes(item.byteSize))
                            .font(.system(size: 12))
                            .foregroundStyle(ICopyTheme.muted)
                    }
                    Spacer()
                    Image(systemName: "chevron.right")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(ICopyTheme.muted)
                }
                .padding(12)
                .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .buttonStyle(.plain)
        case .text, .url, .handoff:
            Button {
                previewItem = item
            } label: {
                Text(item.displayTitle)
                    .font(.system(size: 14.5))
                    .foregroundStyle(item.kind == .url ? ICopyTheme.primary : ICopyTheme.ink)
                    .lineLimit(5)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(14)
                    .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
            }
            .buttonStyle(.plain)
        }
    }

    // MARK: - Recent History Card

    private var recentHistoryCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(t.historyTitle)
                    .font(.system(size: 11.5, weight: .bold))
                    .tracking(0.8)
                    .foregroundStyle(ICopyTheme.muted)
                Spacer()
                if !model.history.isEmpty {
                    Button {
                        model.clearHistory()
                    } label: {
                        Label(t.clearAll, systemImage: "trash")
                            .font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(ICopyTheme.danger)
                            .padding(.horizontal, 10)
                            .padding(.vertical, 5)
                            .background(ICopyTheme.dangerSoft, in: Capsule())
                    }
                    .buttonStyle(.plain)
                }
            }

            if model.history.isEmpty {
                Text(t.emptyHistory)
                    .font(.system(size: 13.5))
                    .foregroundStyle(ICopyTheme.muted.opacity(0.85))
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.vertical, 4)
            } else {
                VStack(spacing: 10) {
                    ForEach(model.history) { item in
                        historyRow(item)
                    }
                }
            }
        }
        .padding(18)
        .background(ICopyTheme.card, in: RoundedRectangle(cornerRadius: 22, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
        .shadow(color: ICopyTheme.ink.opacity(0.05), radius: 12, y: 4)
    }

    private func historyRow(_ item: ClipboardItem) -> some View {
        HStack(spacing: 10) {
            // Thumbnail / Badge
            historyThumb(item)

            VStack(alignment: .leading, spacing: 3) {
                Text("\(item.direction == "in" ? "↓ \(t.received)" : "↑ \(t.sent)") · \(item.kind.badge) · \(item.timeString)")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(ICopyTheme.muted)
                Text(item.displayTitle)
                    .font(.system(size: 13.5, weight: .medium))
                    .foregroundStyle(ICopyTheme.ink)
                    .lineLimit(1)
            }

            Spacer(minLength: 4)

            Button {
                previewItem = item
            } label: {
                Label(t.view, systemImage: "arrow.up.left.and.arrow.down.right")
                    .labelStyle(.iconOnly)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(ICopyTheme.primary)
                    .frame(width: 32, height: 32)
                    .background(ICopyTheme.primarySoft, in: Circle())
            }
            .buttonStyle(.plain)

            Button {
                model.copyItemToClipboard(item)
            } label: {
                Label(t.copy, systemImage: "doc.on.doc")
                    .labelStyle(.iconOnly)
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(ICopyTheme.ink)
                    .frame(width: 32, height: 32)
                    .background(ICopyTheme.chipBg, in: Circle())
            }
            .buttonStyle(.plain)

            Button {
                model.removeHistoryItem(item)
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 11, weight: .bold))
                    .foregroundStyle(ICopyTheme.muted)
                    .frame(width: 26, height: 26)
            }
            .buttonStyle(.plain)
        }
        .padding(10)
        .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 15, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 15, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
    }

    @ViewBuilder
    private func historyThumb(_ item: ClipboardItem) -> some View {
        if let thumb = item.thumbnail {
            ZStack {
                Image(uiImage: thumb)
                    .resizable()
                    .scaledToFill()
                    .frame(width: 44, height: 44)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
                if item.kind == .video {
                    Image(systemName: "play.fill")
                        .font(.system(size: 13))
                        .foregroundStyle(.white)
                        .padding(5)
                        .background(.black.opacity(0.55), in: Circle())
                }
            }
        } else {
            ZStack {
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .fill(ICopyTheme.primarySoft)
                    .frame(width: 44, height: 44)
                Image(systemName: item.kind.systemImage)
                    .font(.system(size: 18, weight: .semibold))
                    .foregroundStyle(ICopyTheme.primary)
            }
        }
    }

    // MARK: - Capability Chips & Footer (1:1 Pixel 7)

    private var capabilityChips: some View {
        HStack(spacing: 8) {
            capChip("doc.text", t.chipText, fg: ICopyTheme.primary, bg: ICopyTheme.primarySoft)
            capChip("link", t.chipLinks, fg: ICopyTheme.emeraldText, bg: ICopyTheme.emeraldSoft)
            capChip("photo", t.chipMedia, fg: ICopyTheme.primary, bg: ICopyTheme.primarySoft)
        }
    }

    private func capChip(_ icon: String, _ label: String, fg: Color, bg: Color) -> some View {
        HStack(spacing: 5) {
            Image(systemName: icon)
                .font(.system(size: 11, weight: .semibold))
            Text(label)
                .font(.system(size: 11.5, weight: .bold))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .foregroundStyle(fg)
        .padding(.vertical, 7)
        .padding(.horizontal, 10)
        .background(bg, in: Capsule())
    }

    private var footerBar: some View {
        HStack(alignment: .center, spacing: 8) {
            Text(t.pairedFooter(total: model.peers.count, onlineCloud: model.account.onlineDevices.count))
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(ICopyTheme.muted)
                .lineLimit(1)
                .minimumScaleFactor(0.75)
            Spacer(minLength: 4)
            Button {
                model.startWebShare()
                showMainWebShareSheet = true
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "qrcode")
                    Text("Web QR")
                        .lineLimit(1)
                }
                .font(.system(size: 12.5, weight: .bold))
                .foregroundStyle(ICopyTheme.primary)
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(ICopyTheme.primarySoft, in: Capsule())
                .fixedSize(horizontal: true, vertical: false)
            }
            .buttonStyle(.plain)
            .sheet(isPresented: $showMainWebShareSheet) {
                WebShareSheetView(model: model)
            }
            Button {
                model.showSettingsSheet = true
            } label: {
                HStack(alignment: .center, spacing: 5) {
                    Image(systemName: "gearshape")
                    Text(t.settingsAndPairing)
                        .lineLimit(1)
                }
                .font(.system(size: 13, weight: .bold))
                .foregroundStyle(ICopyTheme.emeraldText)
                .fixedSize(horizontal: true, vertical: false)
            }
            .buttonStyle(.plain)
        }
    }

    // MARK: - Helpers

    private func openOrShare(_ item: ClipboardItem) {
        if item.kind == .url, let text = item.text, let url = URL(string: text) {
            openURL(url)
            return
        }
        presentShare(for: item)
    }

    private func presentShare(for item: ClipboardItem) {
        if let url = item.fileURL {
            shareItems = [url]
        } else if let data = item.imageData, let img = UIImage(data: data) {
            shareItems = [img]
        } else if let text = item.text {
            shareItems = [text]
        }
    }
}

// MARK: - Pinch-to-Zoom & Pan Image Lightbox

struct ZoomableImageSheet: View {
    let item: ClipboardItem
    let l10n: ICopyL10n
    let onCopy: () -> Void
    let onShare: () -> Void
    @Environment(\.dismiss) private var dismiss

    @State private var scale: CGFloat = 1.0
    @State private var lastScale: CGFloat = 1.0
    @State private var offset: CGSize = .zero
    @State private var lastOffset: CGSize = .zero

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            if let img = item.thumbnail ?? item.imageData.flatMap(UIImage.init(data:)) {
                Image(uiImage: img)
                    .resizable()
                    .scaledToFit()
                    .scaleEffect(scale)
                    .offset(offset)
                    .gesture(
                        MagnificationGesture()
                            .onChanged { value in
                                scale = min(max(lastScale * value, 1.0), 8.0)
                            }
                            .onEnded { _ in
                                if scale <= 1.02 {
                                    withAnimation(.spring()) {
                                        scale = 1.0
                                        offset = .zero
                                    }
                                    lastScale = 1.0
                                    lastOffset = .zero
                                } else {
                                    lastScale = scale
                                }
                            }
                    )
                    .simultaneousGesture(
                        DragGesture()
                            .onChanged { value in
                                guard scale > 1.05 else { return }
                                offset = CGSize(
                                    width: lastOffset.width + value.translation.width,
                                    height: lastOffset.height + value.translation.height
                                )
                            }
                            .onEnded { _ in
                                lastOffset = offset
                            }
                    )
                    .onTapGesture(count: 2) {
                        withAnimation(.spring()) {
                            if scale > 1.2 {
                                scale = 1.0
                                lastScale = 1.0
                                offset = .zero
                                lastOffset = .zero
                            } else {
                                scale = 2.5
                                lastScale = 2.5
                            }
                        }
                    }
            }

            VStack {
                HStack {
                    Text(String(format: "%.1f×", scale))
                        .font(.system(size: 13, weight: .bold, design: .monospaced))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .background(.white.opacity(0.18), in: Capsule())
                    Spacer()
                    Button { dismiss() } label: {
                        Label(l10n.close, systemImage: "xmark.circle.fill")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 7)
                            .background(.white.opacity(0.18), in: Capsule())
                    }
                }
                .padding()

                Spacer()

                HStack(spacing: 12) {
                    Button { onCopy() } label: {
                        Label(l10n.copy, systemImage: "doc.on.doc")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 18)
                            .padding(.vertical, 11)
                            .background(.white.opacity(0.2), in: Capsule())
                    }
                    Button {
                        dismiss()
                        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { onShare() }
                    } label: {
                        Label(l10n.share, systemImage: "square.and.arrow.up")
                            .font(.system(size: 14, weight: .semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 18)
                            .padding(.vertical, 11)
                            .background(ICopyTheme.primary, in: Capsule())
                    }
                }
                .padding(.bottom, 26)
            }
        }
    }
}

// MARK: - Native Video Player Sheet

struct VideoPlayerSheet: View {
    let item: ClipboardItem
    let l10n: ICopyL10n
    let onShare: () -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var player: AVPlayer?

    var body: some View {
        ZStack(alignment: .top) {
            Color.black.ignoresSafeArea()
            if let player {
                VideoPlayer(player: player)
                    .ignoresSafeArea(edges: .bottom)
            }
            HStack {
                Text(item.filename ?? "Video")
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(.white)
                    .lineLimit(1)
                Spacer()
                Button {
                    dismiss()
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { onShare() }
                } label: {
                    Label(l10n.share, systemImage: "square.and.arrow.up")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 7)
                        .background(ICopyTheme.primary, in: Capsule())
                }
                Button { dismiss() } label: {
                    Label(l10n.close, systemImage: "xmark.circle.fill")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 7)
                        .background(.white.opacity(0.2), in: Capsule())
                }
            }
            .padding()
        }
        .onAppear {
            if let url = item.fileURL {
                let p = AVPlayer(url: url)
                player = p
                p.play()
            }
        }
        .onDisappear {
            player?.pause()
        }
    }
}

// MARK: - Text / File Detail Sheet

struct TextOrFilePreviewSheet: View {
    let item: ClipboardItem
    let l10n: ICopyL10n
    let onCopy: () -> Void
    let onShare: () -> Void
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    if item.kind == .file {
                        HStack(spacing: 12) {
                            Image(systemName: "doc.fill")
                                .font(.system(size: 32))
                                .foregroundStyle(ICopyTheme.primary)
                            VStack(alignment: .leading, spacing: 4) {
                                Text(item.filename ?? "file.bin")
                                    .font(.headline)
                                    .foregroundStyle(ICopyTheme.ink)
                                Text(formatBytes(item.byteSize))
                                    .font(.subheadline)
                                    .foregroundStyle(ICopyTheme.muted)
                            }
                        }
                        .padding()
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                    } else {
                        Text(item.text ?? "")
                            .font(.body)
                            .foregroundStyle(ICopyTheme.ink)
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding()
                            .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                    }

                    HStack(spacing: 10) {
                        Button { onCopy() } label: {
                            Label(l10n.copy, systemImage: "doc.on.doc")
                                .font(.system(size: 14, weight: .semibold))
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 12)
                                .background(ICopyTheme.primarySoft, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                                .foregroundStyle(ICopyTheme.primary)
                        }
                        if item.kind == .url, let text = item.text, let url = URL(string: text) {
                            Button { openURL(url) } label: {
                                Label(l10n.openLink, systemImage: "safari.fill")
                                    .font(.system(size: 14, weight: .semibold))
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 12)
                                    .background(ICopyTheme.brandGradient, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                                    .foregroundStyle(.white)
                            }
                        } else {
                            Button {
                                dismiss()
                                DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { onShare() }
                            } label: {
                                Label(l10n.share, systemImage: "square.and.arrow.up")
                                    .font(.system(size: 14, weight: .semibold))
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 12)
                                    .background(ICopyTheme.brandGradient, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                                    .foregroundStyle(.white)
                            }
                        }
                    }
                }
                .padding()
            }
            .navigationTitle(item.kind.badge)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: {
                        Label(l10n.close, systemImage: "xmark.circle")
                    }
                }
            }
        }
    }
}

// MARK: - Settings & Pairing Sheet (Clean Apple-Native Layout)

struct SettingsSheetView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.dismiss) private var dismiss
    @State private var showPairQrSheet = false
    @State private var showDirectWifiSheet = false
    @State private var showAdvancedSheet = false

    private var t: ICopyL10n { model.l10n }

    var body: some View {
        NavigationStack {
            ScrollView(showsIndicators: false) {
                VStack(spacing: 14) {
                    // 1. Paired Devices
                    settingsCard(title: t.pairedDevices) {
                        if model.peerDetails.isEmpty {
                            Text(t.noPairedYet)
                                .font(.subheadline)
                                .foregroundStyle(ICopyTheme.muted)
                        } else {
                            VStack(spacing: 8) {
                                ForEach(model.peerDetails) { peer in
                                    HStack(spacing: 10) {
                                        ZStack {
                                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                                .fill(ICopyTheme.primarySoft)
                                                .frame(width: 34, height: 34)
                                            Image(systemName: "laptopcomputer.and.iphone")
                                                .font(.system(size: 14, weight: .semibold))
                                                .foregroundStyle(ICopyTheme.primary)
                                        }
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(peer.name)
                                                .font(.system(size: 14, weight: .bold))
                                                .foregroundStyle(ICopyTheme.ink)
                                                .lineLimit(1)
                                            HStack(spacing: 5) {
                                                if peer.lanAddr != nil {
                                                    Text("LAN")
                                                        .font(.system(size: 10, weight: .bold))
                                                        .foregroundStyle(ICopyTheme.emeraldText)
                                                        .padding(.horizontal, 6)
                                                        .padding(.vertical, 2)
                                                        .background(ICopyTheme.emeraldSoft, in: Capsule())
                                                }
                                                if peer.cloudOnline {
                                                    Text("Cloud ●")
                                                        .font(.system(size: 10, weight: .bold))
                                                        .foregroundStyle(ICopyTheme.primary)
                                                        .padding(.horizontal, 6)
                                                        .padding(.vertical, 2)
                                                        .background(ICopyTheme.primarySoft, in: Capsule())
                                                }
                                            }
                                        }
                                        Spacer()
                                        Button {
                                            model.revokePeer(peer.id)
                                        } label: {
                                            Label(t.revoke, systemImage: "trash")
                                                .font(.system(size: 12, weight: .semibold))
                                                .foregroundStyle(ICopyTheme.danger)
                                                .padding(.horizontal, 10)
                                                .padding(.vertical, 6)
                                                .background(ICopyTheme.dangerSoft, in: Capsule())
                                        }
                                        .buttonStyle(.plain)
                                    }
                                    .padding(10)
                                    .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                                }
                            }
                        }

                        if model.account.signedIn {
                            Button {
                                model.syncCloudDevices()
                            } label: {
                                Label(t.syncDevices, systemImage: "arrow.triangle.2.circlepath")
                                    .font(.system(size: 13, weight: .semibold))
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 9)
                                    .background(ICopyTheme.primarySoft, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                                    .foregroundStyle(ICopyTheme.primary)
                            }
                            .buttonStyle(.plain)
                        }
                    }

                    // 2. Nearby Devices (Compact header with inline Rescan pill)
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text(t.nearbyLan.uppercased())
                                .font(.system(size: 11, weight: .bold))
                                .tracking(0.7)
                                .foregroundStyle(ICopyTheme.muted)
                            Spacer()
                            Button {
                                model.startLanScan()
                            } label: {
                                HStack(spacing: 5) {
                                    if model.isScanningLan {
                                        ProgressView().scaleEffect(0.75)
                                    } else {
                                        Image(systemName: "wifi")
                                            .font(.system(size: 11.5, weight: .bold))
                                    }
                                    Text(t.rescan)
                                        .font(.system(size: 12, weight: .bold))
                                }
                                .foregroundStyle(ICopyTheme.primary)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 5)
                                .background(ICopyTheme.primarySoft, in: Capsule())
                            }
                            .buttonStyle(.plain)
                        }

                        if model.nearbyDevices.isEmpty {
                            Text(t.noNearbyYet)
                                .font(.subheadline)
                                .foregroundStyle(ICopyTheme.muted)
                        } else {
                            VStack(spacing: 8) {
                                ForEach(model.nearbyDevices) { dev in
                                    let isPaired = model.peers.contains(dev.id)
                                    HStack(spacing: 10) {
                                        VStack(alignment: .leading, spacing: 2) {
                                            Text(dev.name)
                                                .font(.system(size: 14, weight: .bold))
                                                .foregroundStyle(ICopyTheme.ink)
                                            Text(dev.ip)
                                                .font(.system(size: 11.5, design: .monospaced))
                                                .foregroundStyle(ICopyTheme.muted)
                                        }
                                        Spacer()
                                        if isPaired {
                                            Label(t.isVi ? "Đã ghép" : "Paired", systemImage: "checkmark.circle.fill")
                                                .font(.system(size: 12, weight: .semibold))
                                                .foregroundStyle(ICopyTheme.emeraldText)
                                        } else {
                                            Button {
                                                model.requestDirectPair(ip: dev.ip, name: dev.name)
                                            } label: {
                                                Label(t.isVi ? "Kết nối" : "Connect", systemImage: "link")
                                                    .font(.system(size: 12, weight: .bold))
                                                    .foregroundStyle(.white)
                                                    .padding(.horizontal, 12)
                                                    .padding(.vertical, 6)
                                                    .background(ICopyTheme.primary, in: Capsule())
                                            }
                                            .buttonStyle(.plain)
                                        }
                                    }
                                    .padding(10)
                                    .background(isPaired ? ICopyTheme.emeraldSoft.opacity(0.55) : ICopyTheme.bg,
                                                in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                                }
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

                    // 3. Clean Action Menu (4 crisp rows -> dedicated sheets, zero form clutter)
                    VStack(spacing: 0) {
                        menuRow(
                            icon: "qrcode",
                            tint: ICopyTheme.primary,
                            tintBg: ICopyTheme.primarySoft,
                            title: t.isVi ? "Ghép bằng mã QR / PIN" : "Pair via QR / PIN",
                            subtitle: t.isVi ? "Quét mã QR hoặc hiện mã 6 số" : "Scan QR code or show 6-digit PIN"
                        ) {
                            showPairQrSheet = true
                        }
                        Divider().padding(.leading, 56)
                        menuRow(
                            icon: "personalhotspot",
                            tint: ICopyTheme.primary,
                            tintBg: ICopyTheme.primarySoft,
                            title: t.isVi ? "Phát Wi-Fi Trực tiếp (QR)" : "Direct Wi-Fi Hotspot (QR)",
                            subtitle: t.isVi ? "Kết nối ngoại tuyến không cần Router" : "Offline connection without a router"
                        ) {
                            showDirectWifiSheet = true
                        }
                        Divider().padding(.leading, 56)
                        menuRow(
                            icon: "slider.horizontal.3",
                            tint: ICopyTheme.muted,
                            tintBg: ICopyTheme.bg,
                            title: t.isVi ? "Nâng cao" : "Advanced",
                            subtitle: t.isVi ? "Định danh thiết bị & ghép thủ công" : "Device ID & manual pairing"
                        ) {
                            showAdvancedSheet = true
                        }
                    }
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
                }
                .padding(16)
            }
            .background(ICopyTheme.bg.ignoresSafeArea())
            .navigationTitle(t.settingsAndPairing)
            .navigationBarTitleDisplayMode(.inline)
            .onAppear { model.scanLanDevices() }
            .sheet(isPresented: $showPairQrSheet) {
                PairQrPinSheetView(model: model)
            }
            .sheet(isPresented: $showDirectWifiSheet) {
                DirectWifiSheetView(model: model)
            }
            .sheet(isPresented: $showAdvancedSheet) {
                AdvancedSettingsSheetView(model: model)
            }
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: {
                        Label(t.close, systemImage: "xmark.circle")
                    }
                }
            }
        }
    }

    private func menuRow(
        icon: String,
        tint: Color,
        tintBg: Color,
        title: String,
        subtitle: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 10, style: .continuous)
                        .fill(tintBg)
                        .frame(width: 36, height: 36)
                    Image(systemName: icon)
                        .font(.system(size: 16, weight: .semibold))
                        .foregroundStyle(tint)
                }
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.system(size: 14.5, weight: .bold))
                        .foregroundStyle(ICopyTheme.ink)
                    Text(subtitle)
                        .font(.system(size: 12))
                        .foregroundStyle(ICopyTheme.muted)
                        .lineLimit(1)
                }
                Spacer()
                Image(systemName: "chevron.right")
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(ICopyTheme.muted.opacity(0.7))
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }

    private func settingsCard<Content: View>(title: String, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title.uppercased())
                .font(.system(size: 11, weight: .bold))
                .tracking(0.7)
                .foregroundStyle(ICopyTheme.muted)
            content()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(16)
        .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
    }
}

// MARK: - Dedicated Pair via QR / 6-Digit PIN Sheet

private struct PairQrPinSheetView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.dismiss) private var dismiss
    @State private var showQrScanner = false
    @State private var showManualPin = false
    @State private var pinIp = ""
    @State private var pinCode = ""

    private var t: ICopyL10n { model.l10n }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 14) {
                    Text(t.isVi
                         ? "Quét mã QR trên thiết bị khác để ghép ngay, hoặc đưa mã QR của máy này cho thiết bị kia quét:"
                         : "Scan a QR code on another device to pair instantly, or show this device's QR code:")
                        .font(.subheadline)
                        .foregroundStyle(ICopyTheme.muted)
                        .multilineTextAlignment(.center)

                    Button {
                        showQrScanner = true
                    } label: {
                        Label(t.isVi ? "Quét mã QR ghép nối" : "Scan Pairing QR Code", systemImage: "qrcode.viewfinder")
                            .font(.system(size: 15, weight: .bold))
                            .foregroundStyle(.white)
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, 13)
                            .background(ICopyTheme.brandGradient, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
                    }
                    .buttonStyle(.plain)
                    .sheet(isPresented: $showQrScanner) {
                        QrCameraScannerSheet(isVi: t.isVi) { code in
                            showQrScanner = false
                            model.pairWithQrPayload(code)
                            dismiss()
                        }
                    }

                    VStack(spacing: 10) {
                        if let pin = model.activePin {
                            if let qrText = model.activePinQrPayload, let qrImg = makePairQrUIImage(qrText) {
                                Image(uiImage: qrImg)
                                    .interpolation(.none)
                                    .resizable()
                                    .scaledToFit()
                                    .frame(width: 196, height: 196)
                                    .padding(10)
                                    .background(Color.white, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                            }
                            Text(pin)
                                .font(.system(size: 28, weight: .heavy, design: .monospaced))
                                .tracking(6)
                                .foregroundStyle(ICopyTheme.primary)
                            Button {
                                model.startPinSession()
                            } label: {
                                Label(t.isVi ? "Làm mới mã QR" : "Refresh QR", systemImage: "arrow.clockwise")
                                    .font(.system(size: 13, weight: .semibold))
                                    .foregroundStyle(ICopyTheme.primary)
                            }
                            .buttonStyle(.plain)
                        } else {
                            ProgressView().padding(24)
                        }
                    }
                    .frame(maxWidth: .infinity)
                    .padding(16)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

                    VStack(alignment: .leading, spacing: 10) {
                        DisclosureGroup(isExpanded: $showManualPin) {
                            VStack(spacing: 10) {
                                HStack(spacing: 8) {
                                    TextField("IP (192.168.1.x)", text: $pinIp)
                                        .keyboardType(.decimalPad)
                                        .autocorrectionDisabled()
                                        .padding(11)
                                        .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                                    TextField(t.isVi ? "Mã 6 số" : "6-digit PIN", text: $pinCode)
                                        .keyboardType(.numberPad)
                                        .frame(width: 115)
                                        .padding(11)
                                        .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                                }
                                Button {
                                    model.pairWithPin(ip: pinIp, pin: pinCode) { ok in
                                        if ok {
                                            pinCode = ""
                                            dismiss()
                                        }
                                    }
                                } label: {
                                    Label(t.pairDevice, systemImage: "link.badge.plus")
                                        .font(.system(size: 14, weight: .bold))
                                        .foregroundStyle(.white)
                                        .frame(maxWidth: .infinity)
                                        .padding(.vertical, 11)
                                        .background(ICopyTheme.emerald, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                                }
                                .buttonStyle(.plain)
                                .disabled(model.isBusy)
                            }
                            .padding(.top, 10)
                        } label: {
                            Label(t.isVi ? "Nhập IP & mã 6 số thủ công" : "Enter IP & 6-digit PIN manually", systemImage: "keyboard")
                                .font(.system(size: 13.5, weight: .semibold))
                                .foregroundStyle(ICopyTheme.ink)
                        }
                    }
                    .padding(14)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
                }
                .padding(16)
            }
            .background(ICopyTheme.bg.ignoresSafeArea())
            .navigationTitle(t.isVi ? "Ghép bằng mã QR / PIN" : "Pair via QR / PIN")
            .navigationBarTitleDisplayMode(.inline)
            .onAppear { model.startPinSession() }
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
}

// MARK: - Dedicated Advanced Settings Sheet

private struct AdvancedSettingsSheetView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.dismiss) private var dismiss
    @State private var manualCode = ""
    @State private var manualFingerprint = ""

    private var t: ICopyL10n { model.l10n }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 14) {
                    VStack(alignment: .leading, spacing: 10) {
                        HStack {
                            Text(t.thisDevice.uppercased())
                                .font(.system(size: 11, weight: .bold))
                                .tracking(0.7)
                                .foregroundStyle(ICopyTheme.muted)
                            Spacer()
                            Button {
                                UIPasteboard.general.string = "\(model.identityCode)\n\(model.identityFingerprint)"
                                model.showToast(t.isVi ? "Đã sao chép định danh" : "Identity copied")
                            } label: {
                                Label(t.copy, systemImage: "doc.on.doc")
                                    .font(.caption.bold())
                                    .foregroundStyle(ICopyTheme.primary)
                            }
                        }
                        Text(model.identityFingerprint.isEmpty ? "—" : model.identityFingerprint)
                            .font(.system(size: 11.5, design: .monospaced))
                            .foregroundStyle(ICopyTheme.muted)
                            .textSelection(.enabled)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

                    VStack(alignment: .leading, spacing: 10) {
                        Text(t.manualPair.uppercased())
                            .font(.system(size: 11, weight: .bold))
                            .tracking(0.7)
                            .foregroundStyle(ICopyTheme.muted)
                        TextField(t.pairingCode, text: $manualCode)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .padding(11)
                            .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                        TextField(t.fingerprint, text: $manualFingerprint)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .padding(11)
                            .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                        Button {
                            model.pairManual(code: manualCode, fingerprint: manualFingerprint)
                            manualCode = ""
                            manualFingerprint = ""
                            dismiss()
                        } label: {
                            Label(t.pairDevice, systemImage: "link.badge.plus")
                                .font(.system(size: 14, weight: .semibold))
                                .foregroundStyle(.white)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 11)
                                .background(ICopyTheme.brandGradient, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        }
                        .buttonStyle(.plain)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(16)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
                }
                .padding(16)
            }
            .background(ICopyTheme.bg.ignoresSafeArea())
            .navigationTitle(t.isVi ? "Nâng cao" : "Advanced")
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
}

// MARK: - Direct Wi-Fi (QR) & Apple AWDL Sheet

struct DirectWifiSheetView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.dismiss) private var dismiss
    @Environment(\.openURL) private var openURL

    @AppStorage("icopy_hotspot_ssid") private var ssid: String = UIDevice.current.name
    @AppStorage("icopy_hotspot_pass") private var password: String = ""

    private var t: ICopyL10n { model.l10n }

    private func escapeWifi(_ v: String) -> String {
        v.replacingOccurrences(of: "\\", with: "\\\\")
            .replacingOccurrences(of: ";", with: "\\;")
            .replacingOccurrences(of: ",", with: "\\,")
            .replacingOccurrences(of: ":", with: "\\:")
    }

    private var qrImage: UIImage? {
        let cleanSsid = ssid.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanSsid.isEmpty else { return nil }
        let cleanPass = password.trimmingCharacters(in: .whitespacesAndNewlines)
        let payload = cleanPass.isEmpty
            ? "WIFI:T:nopass;S:\(escapeWifi(cleanSsid));;"
            : "WIFI:T:WPA;S:\(escapeWifi(cleanSsid));P:\(escapeWifi(cleanPass));;"
        let filter = CIFilter.qrCodeGenerator()
        filter.setValue(Data(payload.utf8), forKey: "inputMessage")
        filter.setValue("M", forKey: "inputCorrectionLevel")
        guard let output = filter.outputImage else { return nil }
        let scaled = output.transformed(by: CGAffineTransform(scaleX: 10, y: 10))
        let ctx = CIContext()
        guard let cg = ctx.createCGImage(scaled, from: scaled.extent) else { return nil }
        return UIImage(cgImage: cg)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    // Live Apple AWDL P2P Status Badge
                    HStack(spacing: 10) {
                        Circle()
                            .fill(ICopyTheme.emerald)
                            .frame(width: 9, height: 9)
                        Text(t.isVi
                             ? "Apple AWDL P2P đang chạy tự động — iPhone ↔ Mac đồng bộ trực tiếp không cần Wi-Fi / iCloud."
                             : "Apple AWDL P2P is active automatically — iPhone ↔ Mac sync directly without Wi-Fi or iCloud.")
                            .font(.system(size: 12.5, weight: .semibold))
                            .foregroundStyle(ICopyTheme.emeraldText)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(13)
                    .background(ICopyTheme.emeraldSoft, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).stroke(ICopyTheme.emeraldBorder, lineWidth: 1))

                    // Personal Hotspot QR Card for Android / Windows
                    VStack(alignment: .leading, spacing: 12) {
                        Text(t.isVi
                             ? "Để kết nối với Android / Windows khi không có Router Wi-Fi, bật Điểm truy cập cá nhân trên iPhone rồi cho máy kia quét mã QR:"
                             : "To connect with Android / Windows without a Wi-Fi router, enable Personal Hotspot on iPhone and scan this QR code:")
                            .font(.system(size: 13))
                            .foregroundStyle(ICopyTheme.muted)

                        Button {
                            if let url = URL(string: UIApplication.openSettingsURLString) {
                                openURL(url)
                            }
                        } label: {
                            Label(t.isVi ? "Mở Cài đặt Điểm truy cập cá nhân" : "Open Personal Hotspot Settings", systemImage: "personalhotspot")
                                .font(.system(size: 14, weight: .bold))
                                .foregroundStyle(.white)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 12)
                                .background(ICopyTheme.brandGradient, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                        }
                        .buttonStyle(.plain)

                        TextField(t.isVi ? "Tên Điểm truy cập (SSID)" : "Hotspot Name (SSID)", text: $ssid)
                            .autocorrectionDisabled()
                            .padding(11)
                            .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 11, style: .continuous))

                        TextField(t.isVi ? "Mật khẩu Điểm truy cập" : "Hotspot Password", text: $password)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .padding(11)
                            .background(ICopyTheme.bg, in: RoundedRectangle(cornerRadius: 11, style: .continuous))

                        if let img = qrImage {
                            VStack(spacing: 8) {
                                Image(uiImage: img)
                                    .interpolation(.none)
                                    .resizable()
                                    .scaledToFit()
                                    .frame(width: 200, height: 200)
                                    .padding(10)
                                    .background(Color.white, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
                                    .overlay(RoundedRectangle(cornerRadius: 16, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))

                                Text("Wi-Fi: \(ssid)")
                                    .font(.system(size: 13.5, weight: .bold, design: .monospaced))
                                    .foregroundStyle(ICopyTheme.ink)

                                if !password.isEmpty {
                                    Button {
                                        UIPasteboard.general.string = password
                                        model.showToast(t.isVi ? "Đã sao chép mật khẩu!" : "Password copied!")
                                    } label: {
                                        Label(t.isVi ? "Sao chép mật khẩu" : "Copy Password", systemImage: "doc.on.doc")
                                            .font(.system(size: 13, weight: .semibold))
                                            .foregroundStyle(ICopyTheme.primary)
                                            .padding(.horizontal, 14)
                                            .padding(.vertical, 8)
                                            .background(ICopyTheme.primarySoft, in: Capsule())
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .frame(maxWidth: .infinity)
                            .padding(.top, 4)
                        }
                    }
                    .padding(16)
                    .background(Color.white, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
                    .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ICopyTheme.cardBorder, lineWidth: 1))
                }
                .padding(16)
            }
            .background(ICopyTheme.bg.ignoresSafeArea())
            .navigationTitle(t.isVi ? "Phát Wi-Fi Trực tiếp (QR)" : "Direct Wi-Fi Hotspot (QR)")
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
}

// MARK: - Web Share (QR) Sheet

private struct WebShareSheetView: View {
    @ObservedObject var model: ICopyViewModel
    @Environment(\.dismiss) private var dismiss
    private var t: ICopyL10n { model.l10n }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    Text(t.isVi
                         ? "Máy khác (không cần cài ICOPY) chỉ cần cùng Wi-Fi và quét mã QR này để tải hoặc gửi ảnh, video, tệp qua trình duyệt:"
                         : "Any device on the same Wi-Fi can scan this QR code to download or send photos, videos, and files via browser:")
                        .font(.subheadline)
                        .foregroundStyle(ICopyTheme.muted)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 8)

                    if let url = model.webShareUrl {
                        VStack(spacing: 12) {
                            if let qrImg = makePairQrUIImage(url) {
                                Image(uiImage: qrImg)
                                    .interpolation(.none)
                                    .resizable()
                                    .scaledToFit()
                                    .frame(width: 210, height: 210)
                                    .padding(12)
                                    .background(Color.white, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                                    .shadow(color: .black.opacity(0.06), radius: 10, y: 4)
                            }
                            Text(url)
                                .font(.system(size: 12.5, weight: .semibold, design: .monospaced))
                                .foregroundStyle(ICopyTheme.primary)
                                .multilineTextAlignment(.center)
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                                .frame(maxWidth: .infinity)
                                .background(ICopyTheme.primarySoft, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                        }
                        .padding(16)
                        .background(ICopyTheme.card, in: RoundedRectangle(cornerRadius: 20, style: .continuous))

                        HStack(spacing: 10) {
                            Button {
                                UIPasteboard.general.string = url
                                model.showToast(t.isVi ? "Đã sao chép đường dẫn Web QR!" : "Web Share link copied!")
                            } label: {
                                Label(t.isVi ? "Chép link" : "Copy Link", systemImage: "doc.on.doc")
                                    .font(.system(size: 14, weight: .bold))
                                    .foregroundStyle(ICopyTheme.primary)
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 12)
                                    .background(ICopyTheme.primarySoft, in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                            }
                            .buttonStyle(.plain)

                            Button {
                                model.stopWebShare()
                                dismiss()
                            } label: {
                                Label(t.isVi ? "Tắt Web QR" : "Stop", systemImage: "xmark.circle.fill")
                                    .font(.system(size: 14, weight: .bold))
                                    .foregroundStyle(Color(red: 0.86, green: 0.15, blue: 0.15))
                                    .frame(maxWidth: .infinity)
                                    .padding(.vertical, 12)
                                    .background(Color(red: 0.99, green: 0.95, blue: 0.95), in: RoundedRectangle(cornerRadius: 13, style: .continuous))
                            }
                            .buttonStyle(.plain)
                        }
                    } else {
                        ProgressView()
                            .padding(32)
                    }
                }
                .padding(18)
            }
            .background(ICopyTheme.bg.ignoresSafeArea())
            .navigationTitle(t.isVi ? "Chia sẻ Web (QR)" : "Web Share (QR)")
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
}

// MARK: - Native UIKit Share Sheet & QR Pairing Scanner

private func makePairQrUIImage(_ text: String) -> UIImage? {
    let filter = CIFilter.qrCodeGenerator()
    filter.message = Data(text.utf8)
    filter.correctionLevel = "M"
    guard let out = filter.outputImage else { return nil }
    let scaled = out.transformed(by: CGAffineTransform(scaleX: 8, y: 8))
    let ctx = CIContext()
    guard let cg = ctx.createCGImage(scaled, from: scaled.extent) else { return nil }
    return UIImage(cgImage: cg)
}

private struct QrCameraScannerSheet: View {
    let isVi: Bool
    let onScanned: (String) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            ZStack {
                QrCameraPreviewRepresentable(onScanned: onScanned)
                    .ignoresSafeArea()
                VStack {
                    Spacer()
                    Text(isVi ? "Đưa camera vào mã QR ghép nối ICOPY" : "Point camera at an ICOPY pairing QR code")
                        .font(.subheadline.weight(.semibold))
                        .foregroundStyle(.white)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 10)
                        .background(Color.black.opacity(0.68), in: Capsule())
                        .padding(.bottom, 34)
                }
            }
            .navigationTitle(isVi ? "Quét mã QR" : "Scan QR Code")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: {
                        Label(isVi ? "Đóng" : "Close", systemImage: "xmark.circle")
                    }
                }
            }
        }
    }
}

private struct QrCameraPreviewRepresentable: UIViewControllerRepresentable {
    let onScanned: (String) -> Void

    func makeUIViewController(context: Context) -> QrScannerViewController {
        let vc = QrScannerViewController()
        vc.onScanned = onScanned
        return vc
    }

    func updateUIViewController(_ uiViewController: QrScannerViewController, context: Context) {}
}

private final class QrScannerViewController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onScanned: ((String) -> Void)?
    private let session = AVCaptureSession()
    private var previewLayer: AVCaptureVideoPreviewLayer?
    private var didEmit = false

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black
        guard let device = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: device),
              session.canAddInput(input) else { return }
        session.addInput(input)
        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else { return }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        output.metadataObjectTypes = [.qr]
        let preview = AVCaptureVideoPreviewLayer(session: session)
        preview.videoGravity = .resizeAspectFill
        preview.frame = view.bounds
        view.layer.addSublayer(preview)
        previewLayer = preview
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            self?.session.startRunning()
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        previewLayer?.frame = view.bounds
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        if session.isRunning {
            DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                self?.session.stopRunning()
            }
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput metadataObjects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard !didEmit,
              let obj = metadataObjects.first as? AVMetadataMachineReadableCodeObject,
              let value = obj.stringValue,
              !value.isEmpty else { return }
        didEmit = true
        session.stopRunning()
        onScanned?(value)
    }
}

struct ShareSheet: UIViewControllerRepresentable {
    let items: [Any]
    func makeUIViewController(context: Context) -> UIActivityViewController {
        UIActivityViewController(activityItems: items, applicationActivities: nil)
    }
    func updateUIViewController(_ uiViewController: UIActivityViewController, context: Context) {}
}
