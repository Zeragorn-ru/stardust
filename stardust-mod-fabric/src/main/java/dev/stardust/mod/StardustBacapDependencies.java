package dev.stardust.mod;

import dev.stardust.mod.mixin.ContextAwarePredicateAccessor;
import dev.stardust.mod.mixin.EntityPredicateAccessor;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import net.minecraft.advancements.predicates.entity.PlayerPredicate;
import net.minecraft.advancements.triggers.CriteriaTriggers;
import net.minecraft.advancements.triggers.Criterion;
import net.minecraft.advancements.triggers.PlayerTrigger;
import net.minecraft.resources.Identifier;
import net.minecraft.server.PlayerAdvancements;
import net.minecraft.server.ServerAdvancementManager;
import net.minecraft.world.level.storage.loot.LootContext;
import net.minecraft.world.level.storage.loot.predicates.LootItemEntityPropertyCondition;

/** Слушатели BACAP, чьё условие целиком определяется прогрессом одного достижения. */
public final class StardustBacapDependencies {
    private final Map<Identifier, Set<PlayerAdvancements.TriggerInstanceKey>> listeners = new HashMap<>();
    private final Map<PlayerAdvancements.TriggerInstanceKey, Identifier> sources = new HashMap<>();
    private Set<Identifier> pending = new LinkedHashSet<>();

    public interface Owner {
        StardustBacapDependencies stardust$bacapDependencies();
    }

    public boolean register(Criterion<?> criterion, PlayerAdvancements.TriggerInstanceKey listener) {
        if (criterion.trigger() != CriteriaTriggers.LOCATION
                || !listener.advancement().id().getNamespace().equals("blazeandcave")) return false;
        var source = sourceOf((PlayerTrigger.TriggerInstance) criterion.triggerInstance());
        if (source == null) return false;

        register(source, listener);
        return true;
    }

    void register(Identifier source, PlayerAdvancements.TriggerInstanceKey listener) {
        sources.put(listener, source);
        listeners.computeIfAbsent(source, ignored -> new LinkedHashSet<>()).add(listener);
        pending.add(source);
    }

    static Identifier sourceOf(PlayerTrigger.TriggerInstance trigger) {
        var context = trigger.player().orElse(null);
        if (context == null) return null;
        var conditions = ((ContextAwarePredicateAccessor) context).stardust$conditions();
        if (conditions.size() != 1
                || !(conditions.getFirst() instanceof LootItemEntityPropertyCondition entity)
                || entity.entityTarget() != LootContext.EntityTarget.THIS || entity.predicate().isEmpty()) return null;

        var parts = ((EntityPredicateAccessor) (Object) entity.predicate().get()).stardust$parts();
        if (parts.size() != 1 || !(parts.get(PlayerPredicate.CODEC) instanceof PlayerPredicate player)) return null;
        return sourceOf(player);
    }

    static Identifier sourceOf(PlayerPredicate player) {
        if (player.advancements().size() != 1) return null;
        var source = player.advancements().keySet().iterator().next();
        var expected = PlayerPredicate.Builder.player().checkAdvancementDone(source, true).build();
        return expected.equals(player) ? source : null;
    }

    public void remove(PlayerAdvancements.TriggerInstanceKey listener) {
        var source = sources.remove(listener);
        if (source == null) return;
        var targets = listeners.get(source);
        targets.remove(listener);
        if (targets.isEmpty()) {
            listeners.remove(source);
            pending.remove(source);
        }
    }

    public void progressChanged(Identifier source) {
        if (listeners.containsKey(source)) pending.add(source);
    }

    public List<PlayerAdvancements.TriggerInstanceKey> collect(PlayerAdvancements player, ServerAdvancementManager manager) {
        if (pending.isEmpty()) return List.of();
        var changed = pending;
        pending = new LinkedHashSet<>();
        var matches = new ArrayList<PlayerAdvancements.TriggerInstanceKey>();
        for (var source : changed) {
            var targets = listeners.get(source);
            if (targets == null) continue;
            var advancement = manager.get(source);
            if (advancement != null && player.getOrStartProgress(advancement).isDone()) matches.addAll(targets);
        }
        return matches;
    }

    public void award(PlayerAdvancements player, List<PlayerAdvancements.TriggerInstanceKey> matches) {
        for (var match : matches) {
            player.award(match.advancement(), match.criterion());
        }
    }

    public void clear() {
        listeners.clear();
        sources.clear();
        pending.clear();
    }
}
