package dev.stardust.mod;

import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.advancements.AdvancementHolder;
import net.minecraft.advancements.AdvancementProgress;
import net.minecraft.advancements.predicates.entity.PlayerPredicate;
import net.minecraft.advancements.predicates.MinMaxBounds;
import net.minecraft.resources.Identifier;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.PlayerAdvancements;
import net.minecraft.server.ServerAdvancementManager;
import org.junit.BeforeClass;
import org.junit.Test;

import static org.junit.Assert.*;
import static org.mockito.Mockito.*;

public class BacapDependenciesTest {
    @BeforeClass
    public static void bootstrapMinecraft() {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
    }

    @Test
    public void selectsOnlyCompletionOfOneAdvancement() {
        var source = Identifier.parse("blazeandcave:test");
        assertEquals(source, StardustBacapDependencies.sourceOf(
                PlayerPredicate.Builder.player().checkAdvancementDone(source, true).build()));
        assertNull(StardustBacapDependencies.sourceOf(
                PlayerPredicate.Builder.player().checkAdvancementDone(source, false).build()));
        assertNull(StardustBacapDependencies.sourceOf(PlayerPredicate.Builder.player()
                .checkAdvancementDone(source, true).setLevel(MinMaxBounds.Ints.atLeast(5)).build()));
        assertNull(StardustBacapDependencies.sourceOf(PlayerPredicate.Builder.player()
                .checkAdvancementCriterions(source, java.util.Map.of("criterion", true)).build()));
    }

    @Test
    public void queuesSavedProgressChangesAndChainsWithoutPollingUnchangedSources() {
        var dependencies = new StardustBacapDependencies();
        var player = mock(PlayerAdvancements.class);
        var manager = mock(ServerAdvancementManager.class);
        var source = new AdvancementHolder(Identifier.parse("blazeandcave:test"), null);
        var middle = new AdvancementHolder(Identifier.parse("blazeandcave:middle"), null);
        var target = new AdvancementHolder(Identifier.parse("blazeandcave:target"), null);
        var first = new PlayerAdvancements.TriggerInstanceKey(middle, "source");
        var second = new PlayerAdvancements.TriggerInstanceKey(target, "middle");
        var sourceProgress = mock(AdvancementProgress.class);
        var middleProgress = mock(AdvancementProgress.class);
        when(manager.get(source.id())).thenReturn(source);
        when(manager.get(middle.id())).thenReturn(middle);
        when(player.getOrStartProgress(source)).thenReturn(sourceProgress);
        when(player.getOrStartProgress(middle)).thenReturn(middleProgress);
        when(sourceProgress.isDone()).thenReturn(true);

        dependencies.register(source.id(), first);
        dependencies.register(middle.id(), second);
        var matches = dependencies.collect(player, manager);
        assertEquals(List.of(first), matches);
        dependencies.award(player, matches);
        verify(player).award(middle, "source");
        dependencies.remove(first);
        when(middleProgress.isDone()).thenReturn(true);
        dependencies.progressChanged(middle.id());
        assertEquals(List.of(second), dependencies.collect(player, manager));
        verify(manager).get(source.id());
        verify(manager, times(2)).get(middle.id());
        assertTrue(dependencies.collect(player, manager).isEmpty());
        verifyNoMoreInteractions(manager);

        // Отзыв критерия назначения повторно регистрирует слушателя. Если источник
        // тоже отозван до прохода LOCATION, награды в этом проходе не будет.
        dependencies.remove(second);
        dependencies.register(middle.id(), second);
        when(middleProgress.isDone()).thenReturn(false);
        dependencies.progressChanged(middle.id());
        assertTrue(dependencies.collect(player, manager).isEmpty());
        when(middleProgress.isDone()).thenReturn(true);
        dependencies.progressChanged(middle.id());
        assertEquals(List.of(second), dependencies.collect(player, manager));
        dependencies.clear();
        assertTrue(dependencies.collect(player, manager).isEmpty());
    }
}
