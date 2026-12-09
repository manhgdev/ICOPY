import Foundation
import Network

/// Pure Apple `Network.framework` Peer-to-Peer (AWDL) TCP Tunnel Bridge.
/// Works between iPhone, iPad, and Mac with ZERO Wi-Fi router, ZERO Internet,
/// and DIFFERENT iCloud accounts — reusing ICOPY's existing Rust mTLS on 127.0.0.1:43727.
public final class AwdlP2PBridge {
    private static let serviceType = "_icopy-p2p._tcp"
    private let queue = DispatchQueue(label: "com.manhg.icopy.awdl", qos: .userInitiated)
    private var p2pListener: NWListener?
    private var browser: NWBrowser?
    private var selfPeerId: String = ""
    private var localMtlsPort: UInt16 = 43727
    private var peerProxies: [String: PeerProxy] = [:]

    private final class PeerProxy {
        let peerId: String
        let name: String
        let endpoint: NWEndpoint
        let listener: NWListener
        let localPort: UInt16
        init(peerId: String, name: String, endpoint: NWEndpoint, listener: NWListener, localPort: UInt16) {
            self.peerId = peerId
            self.name = name
            self.endpoint = endpoint
            self.listener = listener
            self.localPort = localPort
        }
        func stop() {
            listener.cancel()
        }
    }

    public init() {}

    /// Advertises `_icopy-p2p._tcp` over AWDL and forwards incoming connections to local Rust mTLS.
    public func start(
        selfPeerId: String,
        deviceName: String,
        localMtlsPort: UInt16 = 43727,
        onPeerTunnelReady: @escaping (_ peerId: String, _ name: String, _ localProxyAddr: String) -> Void
    ) {
        guard !selfPeerId.isEmpty else { return }
        stop()
        self.selfPeerId = selfPeerId
        self.localMtlsPort = localMtlsPort

        // 1. Start AWDL NWListener -> forwards inbound AWDL TCP to 127.0.0.1:<localMtlsPort>
        let listenParams = NWParameters.tcp
        listenParams.includePeerToPeer = true
        if let tcp = listenParams.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options {
            tcp.noDelay = true
        }
        if let listener = try? NWListener(using: listenParams) {
            var txt = NWTXTRecord()
            txt["id"] = selfPeerId
            txt["name"] = deviceName
            listener.service = NWListener.Service(name: deviceName, type: Self.serviceType, txtRecord: txt)
            listener.newConnectionHandler = { [weak self] inbound in
                guard let self else { inbound.cancel(); return }
                self.bridgeConnection(inbound, toLocalPort: self.localMtlsPort)
            }
            listener.start(queue: queue)
            self.p2pListener = listener
        }

        // 2. Start AWDL NWBrowser -> opens local 127.0.0.1:<ephemeral> proxy per discovered peer
        let browseParams = NWParameters()
        browseParams.includePeerToPeer = true
        let browser = NWBrowser(
            for: .bonjourWithTXTRecord(type: Self.serviceType, domain: "local."),
            using: browseParams
        )
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            guard let self else { return }
            for result in results {
                guard case .bonjour(let txt) = result.metadata,
                      let peerId = txt["id"],
                      !peerId.isEmpty,
                      peerId != self.selfPeerId else { continue }
                let peerName = txt["name"] ?? {
                    if case .service(let svcName, _, _, _) = result.endpoint { return svcName }
                    return "Apple Device"
                }()
                self.ensureProxy(
                    peerId: peerId,
                    name: peerName,
                    endpoint: result.endpoint,
                    onReady: onPeerTunnelReady
                )
            }
        }
        browser.start(queue: queue)
        self.browser = browser
    }

    public func stop() {
        p2pListener?.cancel()
        p2pListener = nil
        browser?.cancel()
        browser = nil
        for (_, proxy) in peerProxies {
            proxy.stop()
        }
        peerProxies.removeAll()
    }

    private func ensureProxy(
        peerId: String,
        name: String,
        endpoint: NWEndpoint,
        onReady: @escaping (_ peerId: String, _ name: String, _ localProxyAddr: String) -> Void
    ) {
        if let existing = peerProxies[peerId] {
            onReady(peerId, name, "127.0.0.1:\(existing.localPort)")
            return
        }
        let localParams = NWParameters.tcp
        localParams.requiredLocalEndpoint = NWEndpoint.hostPort(host: .ipv4(.loopback), port: .any)
        if let tcp = localParams.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options {
            tcp.noDelay = true
        }
        guard let proxyListener = try? NWListener(using: localParams) else { return }
        proxyListener.stateUpdateHandler = { [weak self] state in
            guard let self else { return }
            if case .ready = state, let port = proxyListener.port?.rawValue, port > 0 {
                let proxy = PeerProxy(
                    peerId: peerId,
                    name: name,
                    endpoint: endpoint,
                    listener: proxyListener,
                    localPort: port
                )
                self.peerProxies[peerId] = proxy
                onReady(peerId, name, "127.0.0.1:\(port)")
            }
        }
        proxyListener.newConnectionHandler = { [weak self] localClient in
            guard let self else { localClient.cancel(); return }
            let awdlParams = NWParameters.tcp
            awdlParams.includePeerToPeer = true
            if let tcp = awdlParams.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options {
                tcp.noDelay = true
            }
            let remote = NWConnection(to: endpoint, using: awdlParams)
            self.pipeBidirectional(localClient, remote)
        }
        proxyListener.start(queue: queue)
    }

    private func bridgeConnection(_ inbound: NWConnection, toLocalPort port: UInt16) {
        guard let nwPort = NWEndpoint.Port(rawValue: port) else {
            inbound.cancel()
            return
        }
        let localParams = NWParameters.tcp
        if let tcp = localParams.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options {
            tcp.noDelay = true
        }
        let local = NWConnection(host: .ipv4(.loopback), port: nwPort, using: localParams)
        pipeBidirectional(inbound, local)
    }

    private func pipeBidirectional(_ a: NWConnection, _ b: NWConnection) {
        a.stateUpdateHandler = { state in
            if case .failed = state { a.cancel(); b.cancel() }
            else if case .cancelled = state { b.cancel() }
        }
        b.stateUpdateHandler = { state in
            if case .failed = state { a.cancel(); b.cancel() }
            else if case .cancelled = state { a.cancel() }
        }
        a.start(queue: queue)
        b.start(queue: queue)
        forward(from: a, to: b)
        forward(from: b, to: a)
    }

    private func forward(from src: NWConnection, to dst: NWConnection) {
        src.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, isComplete, error in
            if let data, !data.isEmpty {
                dst.send(content: data, completion: .contentProcessed { sendErr in
                    if sendErr != nil {
                        src.cancel()
                        dst.cancel()
                    } else if isComplete || error != nil {
                        dst.send(content: nil, contentContext: .finalMessage, isComplete: true, completion: .idempotent)
                        src.cancel()
                    } else {
                        self?.forward(from: src, to: dst)
                    }
                })
            } else if isComplete || error != nil {
                dst.send(content: nil, contentContext: .finalMessage, isComplete: true, completion: .idempotent)
                src.cancel()
            } else {
                self?.forward(from: src, to: dst)
            }
        }
    }
}
