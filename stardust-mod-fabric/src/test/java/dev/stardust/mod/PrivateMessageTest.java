package dev.stardust.mod;

import net.minecraft.ChatFormatting;
import net.minecraft.network.chat.ClickEvent;
import net.minecraft.network.chat.Component;
import net.minecraft.network.chat.TextColor;
import org.junit.Test;

import static org.junit.Assert.*;

public class PrivateMessageTest {
    @Test
    public void directionsAreDistinctAndOnlyPlayerNameIsClickable() {
        var reply = new ClickEvent.SuggestCommand("/w Alex ");
        var name = Component.literal("Alex").withStyle(style -> style.withClickEvent(reply));
        var incoming = StardustServerLifecycle.formatPrivateMessage(true, name, "Привет!");
        var outgoing = StardustServerLifecycle.formatPrivateMessage(false, name, "Привет!");

        assertEquals("[ЛС] ← Alex: Привет!", incoming.getString());
        assertEquals("[ЛС] → Alex: Привет!", outgoing.getString());
        assertNotEquals(incoming.getSiblings().getFirst().getStyle().getColor(),
                outgoing.getSiblings().getFirst().getStyle().getColor());
        for (var message : new Component[]{incoming, outgoing}) {
            var parts = message.getSiblings();
            assertEquals(reply, parts.get(2).getStyle().getClickEvent());
            var body = parts.getLast().getStyle();
            assertNull(message.getStyle().getClickEvent());
            assertNull(body.getClickEvent());
            assertEquals(TextColor.fromLegacyFormat(ChatFormatting.WHITE), body.getColor());
        }
    }
}
