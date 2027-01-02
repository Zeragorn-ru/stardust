package dev.stardust.mod.mixin;

import com.mojang.blaze3d.platform.TextInputManager;
import java.util.Locale;
import org.spongepowered.asm.mixin.Mixin;
import org.spongepowered.asm.mixin.injection.At;
import org.spongepowered.asm.mixin.injection.Inject;
import org.spongepowered.asm.mixin.injection.callback.CallbackInfo;

/**
 * macOS: вне полей ввода игра выключает IME, и система переключает раскладку на латинскую
 * при каждом фокусе окна. Клавиши управления читаются по физическим кодам, поэтому
 * режим ввода на macOS не трогаем совсем.
 */
@Mixin(TextInputManager.class)
public class TextInputManagerMixin {
    // require = 0: удобство не должно ронять игру, если метод переименуют.
    @Inject(method = "setIMEInputMode", at = @At("HEAD"), cancellable = true, require = 0)
    private void stardust$keepKeyboardLayout(boolean enabled, CallbackInfo ci) {
        if (System.getProperty("os.name").toLowerCase(Locale.ROOT).startsWith("mac")) {
            ci.cancel();
        }
    }
}
