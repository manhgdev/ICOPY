import SwiftUI

@main
struct ICopyApp: App {
    @StateObject private var model = ICopyViewModel()

    var body: some Scene {
        WindowGroup {
            ContentView(model: model)
                .onOpenURL { url in
                    if url.host?.lowercased() == "pair" {
                        model.pairWithQrPayload(url.absoluteString)
                    } else {
                        model.handleOAuthCallback(url: url)
                    }
                }
        }
    }
}
