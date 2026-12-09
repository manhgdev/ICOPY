import Foundation
import Network

/// Swift bridge wrapping the Rust `libicopy.a` static library (`src/apple_ffi.rs`).
/// Uses Apple's native `NWBrowser` on iOS/macOS to discover `_icopy._tcp` peers
/// alongside Rust's 3-layer `scan_lan` (`/24` subnet + UDP multicast + mDNS).
public final class ICopyBridge {
    private let storePath: String
    private var browser: NWBrowser?
    private var netService: NetService?
    private let awdl = AwdlP2PBridge()

    public init(storeDirectory: URL) throws {
        try FileManager.default.createDirectory(at: storeDirectory, withIntermediateDirectories: true)
        self.storePath = storeDirectory.path
    }

    public func call(command: String, args: [String: Any] = [:]) throws -> Any? {
        let data = try JSONSerialization.data(withJSONObject: args, options: [])
        let argsString = String(data: data, encoding: .utf8) ?? "{}"

        let rawPtr: UnsafeMutablePointer<CChar>? = storePath.withCString { pathPtr in
            command.withCString { cmdPtr in
                argsString.withCString { argsPtr in
                    icopy_call(pathPtr, cmdPtr, argsPtr)
                }
            }
        }
        guard let ptr = rawPtr else {
            throw NSError(domain: "ICopyBridge", code: -1, userInfo: [NSLocalizedDescriptionKey: "Null FFI response"])
        }
        defer { icopy_free_string(ptr) }

        let jsonStr = String(cString: ptr)
        guard let respData = jsonStr.data(using: .utf8),
              let obj = try JSONSerialization.jsonObject(with: respData) as? [String: Any] else {
            throw NSError(domain: "ICopyBridge", code: -2, userInfo: [NSLocalizedDescriptionKey: "Invalid JSON response"])
        }
        if let errMsg = obj["error"] as? String {
            throw NSError(domain: "ICopyBridge", code: -3, userInfo: [NSLocalizedDescriptionKey: errMsg])
        }
        return obj["value"]
    }

    public func startLanDiscovery(onPeerFound: @escaping (_ peerId: String, _ name: String, _ ip: String) -> Void) {
        let params = NWParameters()
        params.includePeerToPeer = true
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_icopy._tcp", domain: "local."), using: params)
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            for result in results {
                guard case .service(let svcName, _, _, _) = result.endpoint else { continue }
                var peerId = ""
                var displayName = svcName
                if case .bonjour(let txt) = result.metadata {
                    if let id = txt["id"], !id.isEmpty { peerId = id }
                    if let n = txt["name"], !n.trimmingCharacters(in: .whitespaces).isEmpty {
                        displayName = n
                    }
                }
                let tcpParams = NWParameters.tcp
                if let ipOpts = tcpParams.defaultProtocolStack.internetProtocol as? NWProtocolIP.Options {
                    ipOpts.version = .v4
                }
                let conn = NWConnection(to: result.endpoint, using: tcpParams)
                conn.stateUpdateHandler = { state in
                    if case .ready = state,
                       let remote = conn.currentPath?.remoteEndpoint,
                       case .hostPort(let host, let port) = remote {
                        let rawHost = "\(host)"
                        let cleanIp = rawHost.components(separatedBy: "%").first ?? rawHost
                        let addr = cleanIp.contains(":") ? "[\(cleanIp)]:\(port)" : "\(cleanIp):\(port)"
                        if !peerId.isEmpty {
                            _ = try? self?.call(command: "register_lan_peer_addr", args: [
                                "peer": peerId,
                                "addr": addr,
                                "name": displayName,
                            ])
                        }
                        onPeerFound(peerId.isEmpty ? cleanIp : peerId, displayName, cleanIp)
                        conn.cancel()
                    }
                }
                conn.start(queue: .global(qos: .utility))
            }
        }
        browser.start(queue: .global(qos: .utility))
        self.browser = browser
    }

    public func startLanAdvertising(peerId: String, name: String) {
        DispatchQueue.main.async { [weak self] in
            guard let self, !peerId.isEmpty else { return }
            self.netService?.stop()
            let svc = NetService(domain: "local.", type: "_icopy._tcp.", name: name, port: 43727)
            let txt = NetService.data(fromTXTRecord: [
                "id": Data(peerId.utf8),
                "name": Data(name.utf8),
            ])
            svc.setTXTRecord(txt)
            svc.publish()
            self.netService = svc

            // Also start Apple AWDL P2P tunnel (works with zero Wi-Fi router & different iCloud!)
            self.awdl.start(selfPeerId: peerId, deviceName: name, localMtlsPort: 43727) { [weak self] remoteId, remoteName, proxyAddr in
                _ = try? self?.call(command: "register_lan_peer_addr", args: [
                    "peer": remoteId,
                    "addr": proxyAddr,
                    "name": remoteName,
                ])
            }
        }
    }

    public func stopLanDiscovery() {
        browser?.cancel()
        browser = nil
    }
}
