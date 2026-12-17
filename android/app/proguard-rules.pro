# Keep RootService subclasses instantiated via reflection in root app_process (libsu IPC)
-keep public class * extends com.topjohnwu.superuser.ipc.RootService {
    public <init>();
}

# Keep AIDL/Binder fallback interfaces & Parcelables under R8 Full Mode
-keep class * extends android.os.IInterface {
    *;
}
-keep public class * extends android.os.Binder {
    <init>();
}
-keep class * implements android.os.Parcelable {
    public static final android.os.Parcelable$Creator *;
}

# Defensive keep for FileProvider instantiation under R8 Full Mode
-keep public class * extends androidx.core.content.FileProvider {
    <init>();
}

# Shrink code and resources without obfuscating stack traces in open-source builds
-dontobfuscate
