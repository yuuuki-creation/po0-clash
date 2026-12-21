// swift-tools-version:5.9
import PackageDescription

// scripts/bundle.sh builds .gocore/libpo0core.a and Sources/Po0CoreC/libpo0core.h from GoCore.
let root = Context.packageDirectory

let package = Package(
    name: "Po0Clash",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "po0-clash", targets: ["Po0Clash"]),
    ],
    targets: [
        .executableTarget(
            name: "Po0Clash",
            dependencies: ["Po0Core", "Po0System"],
            path: "Sources/Po0Clash"
        ),
        .target(name: "Po0System", path: "Sources/Po0System"),
        .systemLibrary(name: "Po0CoreC", path: "Sources/Po0CoreC"),
        .target(
            name: "Po0Core",
            dependencies: ["Po0CoreC"],
            path: "Sources/Po0Core",
            linkerSettings: [
                .unsafeFlags(["-L\(root)/.gocore"]),
                .linkedLibrary("po0core"),
                .linkedFramework("CoreFoundation"),
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
            ]
        ),
    ],
    swiftLanguageVersions: [.v5]
)
