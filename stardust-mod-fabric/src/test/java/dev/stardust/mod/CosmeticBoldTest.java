package dev.stardust.mod;

import org.junit.Test;

import static org.junit.Assert.assertEquals;

public class CosmeticBoldTest {
    @Test
    public void gradientReappliesBoldAfterEachColorAndResetsItAfterName() {
        assertEquals("&#FF0000&lA&#800080&lB&#0000FF&lC&r",
                StardustTabIntegration.formatGradient("ABC", "#ff0000", "#0000ff", true));
        assertEquals("&#FF0000A&#0000FFB",
                StardustTabIntegration.formatGradient("AB", "#ff0000", "#0000ff", false));
        assertEquals("&#FF0000&lA&r",
                StardustTabIntegration.formatGradient("A", "#ff0000", "#0000ff", true));
    }

    @Test
    public void badgeBoldDoesNotDependOnItsColor() {
        assertEquals("&#ff0000&l⭐", StardustTabIntegration.formatBadge("⭐️", "#ff0000", true));
        assertEquals("&l⭐", StardustTabIntegration.formatBadge("⭐", null, true));
        assertEquals("&#ff0000⭐", StardustTabIntegration.formatBadge("⭐", "#ff0000", false));
    }
}
