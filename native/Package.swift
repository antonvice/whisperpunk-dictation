// swift-tools-version: 6.2
import PackageDescription
let package = Package(
    name: "WhisperpunkASR",
    platforms: [.macOS(.v14)],
    targets: [.executableTarget(name: "WhisperpunkASR"), .testTarget(name: "WhisperpunkASRTests", dependencies: ["WhisperpunkASR"])]
)
