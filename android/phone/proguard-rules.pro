# Keep Rust JNI bridge methods
-keep class local.icopy.Native {
    native <methods>;
    public static <methods>;
    *;
}
-keep class local.icopy.BiometricVault { *; }
