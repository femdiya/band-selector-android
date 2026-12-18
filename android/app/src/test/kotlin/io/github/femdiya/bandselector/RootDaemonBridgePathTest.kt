package io.github.femdiya.bandselector

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class RootDaemonBridgePathTest {

    @get:Rule
    val tempFolder = TemporaryFolder()

    @Test
    fun isSafeNativeBinaryPath_acceptsAndroid11PlusAndLegacyPaths() {
        val validPaths = listOf(
            "/data/app/~~55DaOesDzCWisBZcdJhZlQ==/io.github.femdiya.bandselector-PBpPx97wg3Gw3_GE4tN9JQ==/lib/arm64/libbandd.so",
            "/data/app/io.github.femdiya.bandselector-1/lib/arm64/libbandd.so",
            "/data/app/~~abc+def=/pkg@user,1/lib/arm64-v8a/libbandd.so",
        )
        for (path in validPaths) {
            assertTrue("Expected safe path: $path", RootDaemonBridge.isSafeNativeBinaryPath(path))
        }
    }

    @Test
    fun isSafeNativeBinaryPath_rejectsShellMetacharactersAndTraversal() {
        val unsafePaths = listOf(
            "/data/app/bad'quote/lib/arm64/libbandd.so",
            "/data/app/with space/lib/arm64/libbandd.so",
            "/data/app/\$(id)/lib/arm64/libbandd.so",
            "/data/app/`id`/lib/arm64/libbandd.so",
            "/data/app/a;id/lib/arm64/libbandd.so",
            "/data/app/a|id/lib/arm64/libbandd.so",
            "/data/app/a&id/lib/arm64/libbandd.so",
            "/data/app/line1\nline2/lib/arm64/libbandd.so",
            "relative/path/lib/arm64/libbandd.so",
            "/data/app/foo/../bar/libbandd.so",
        )
        for (path in unsafePaths) {
            assertFalse("Expected unsafe path: $path", RootDaemonBridge.isSafeNativeBinaryPath(path))
        }
    }

    @Test
    fun validateNativeBinaryFile_acceptsExecutableInsideNativeLibDir() {
        val nativeLibDir = tempFolder.newFolder("lib", "arm64")
        val bin = File(nativeLibDir, "libbandd.so").apply {
            writeText("elf")
            setExecutable(true)
        }

        val validated = RootDaemonBridge.validateNativeBinaryFile(nativeLibDir, bin)
        assertEquals(bin.canonicalFile, validated)
    }

    @Test
    fun validateNativeBinaryFile_rejectsMissingWrongNameOrOutsideDir() {
        val nativeLibDir = tempFolder.newFolder("lib", "arm64")
        val outsideDir = tempFolder.newFolder("other")

        val missing = File(nativeLibDir, "libbandd.so")
        assertThrowsIllegalState {
            RootDaemonBridge.validateNativeBinaryFile(nativeLibDir, missing)
        }

        val wrongName = File(nativeLibDir, "other.so").apply {
            writeText("elf")
            setExecutable(true)
        }
        assertThrowsIllegalState {
            RootDaemonBridge.validateNativeBinaryFile(nativeLibDir, wrongName)
        }

        val outsideBin = File(outsideDir, "libbandd.so").apply {
            writeText("elf")
            setExecutable(true)
        }
        assertThrowsIllegalState {
            RootDaemonBridge.validateNativeBinaryFile(nativeLibDir, outsideBin)
        }
    }

    private fun assertThrowsIllegalState(block: () -> Unit) {
        var threw = false
        try {
            block()
        } catch (_: IllegalStateException) {
            threw = true
        }
        assertTrue("Expected IllegalStateException", threw)
    }
}
