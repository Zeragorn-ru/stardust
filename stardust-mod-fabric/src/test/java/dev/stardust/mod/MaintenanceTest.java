package dev.stardust.mod;

import org.junit.Test;

import java.time.Duration;
import java.util.UUID;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertNotNull;
import static org.junit.Assert.assertNull;
import static org.junit.Assert.assertThrows;

public class MaintenanceTest {
    private static final UUID ADMIN = UUID.fromString("12345678-1234-5678-90ab-1234567890ab");
    private static final UUID PLAYER = UUID.fromString("abcdef00-1234-5678-90ab-1234567890ab");
    private static final long RECEIVED_AT = 1000;

    @Test
    public void activeSnapshotOnlyAllowsAdminAndDisplaysLiteralComment() {
        var snapshot = StardustMaintenance.parse("""
                {"enabled":true,"comment":"<red>&c§a %s","adminUuids":["123456781234567890ab1234567890ab"]}
                """, RECEIVED_AT);
        var view = new StardustMaintenance.State(true,snapshot).view(RECEIVED_AT);
        assertNull(view.denial(ADMIN));
        assertEquals("Сейчас проводятся техработы.\n<red>&c§a %s", view.denial(PLAYER).getString());
        assertNotNull(view.denial(null)); // Нет аутентифицированного UUID (offline-mode).
    }

    @Test
    public void expiryRevokesOnlyAdminExceptions() {
        var snapshot = StardustMaintenance.parse("""
                {"enabled":true,"comment":"","adminUuids":["123456781234567890ab1234567890ab"]}
                """, RECEIVED_AT);
        var state = new StardustMaintenance.State(true,snapshot);
        long expires = RECEIVED_AT + Duration.ofMinutes(1).toNanos();
        assertNull(state.view(expires - 1).denial(ADMIN));
        assertEquals("Сейчас проводятся техработы.", state.activeView(expires).denial(ADMIN).getString());
        assertNotNull(state.view(expires).denial(PLAYER));
    }

    @Test
    public void startupWithoutConfirmationDeniesLoginButDoesNotKick() {
        var pending = new StardustMaintenance.State(true,null);
        assertNotNull(pending.view(RECEIVED_AT).denial(ADMIN));
        assertNull(pending.activeView(RECEIVED_AT).denial(PLAYER));
        assertNull(new StardustMaintenance.State(false, null).view(RECEIVED_AT).denial(PLAYER));
    }

    @Test
    public void disabledSnapshotDoesNotRestrictAndInvalidUuidIsRejected() {
        var snapshot = StardustMaintenance.parse("""
                {"enabled":false,"comment":"не показывать","adminUuids":[]}
                """, RECEIVED_AT);
        assertNull(new StardustMaintenance.State(true,snapshot).view(RECEIVED_AT).denial(PLAYER));
        assertThrows(IllegalArgumentException.class, () -> StardustMaintenance.parse("""
                {"enabled":true,"comment":"","adminUuids":["123"]}
                """, RECEIVED_AT));
    }
}
