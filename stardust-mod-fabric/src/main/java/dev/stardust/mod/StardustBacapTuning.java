package dev.stardust.mod;

import net.fabricmc.fabric.api.event.lifecycle.v1.ServerEntityEvents;
import net.fabricmc.fabric.api.event.lifecycle.v1.ServerTickEvents;
import net.fabricmc.fabric.api.event.player.UseBlockCallback;
import net.minecraft.core.BlockPos;
import net.minecraft.core.particles.ParticleTypes;
import net.minecraft.resources.Identifier;
import net.minecraft.network.chat.Component;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.tags.TagKey;
import net.minecraft.world.InteractionResult;
import net.minecraft.world.entity.AgeableMob;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.animal.chicken.Chicken;
import net.minecraft.world.entity.animal.chicken.ChickenVariants;
import net.minecraft.world.entity.animal.cow.Cow;
import net.minecraft.world.entity.animal.cow.CowVariants;
import net.minecraft.world.entity.animal.pig.Pig;
import net.minecraft.world.entity.animal.pig.PigVariants;
import net.minecraft.world.entity.decoration.painting.Painting;
import net.minecraft.world.entity.monster.zombie.Zombie;
import net.minecraft.world.entity.AreaEffectCloud;
import net.minecraft.world.food.FoodData;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.AABB;

import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.UUID;

/**
 * Оптимизация Blaze and Caves Advancements: перенос дорогих датапак-проверок
 * в нативные события/тикеры мода.
 *
 * <p>Что убрано из датапака (см. one_second_timer/tick_timer) и чем заменено:</p>
 * <ul>
 *   <li>Dimension Penetration — пер-тик {@code @e[type=arrow]} → тег стрелки
 *       при её загрузке в измерении (идемпотентно, как dimpen_tag).</li>
 *   <li>Gas — пер-тик {@code @e[type=area_effect_cloud]} → тег облака при
 *       загрузке (без dragon_breath-частицы = облако создано игроком).</li>
 *   <li>Reunion-ачивки (Three Little Pigs, Beef Moover, Chick Buffet, Family
 *       Reunion, Bone to Party), Animal Kingdom и счётчики (sheep/creaking/
 *       wardens/eggs/copper golem) — десятки {@code @e}-сканов на игрока в
 *       секунду → один radius-100 запрос на игрока в секунду + фильтр в Java.</li>
 *   <li>Art Gallery — 46 NBT-селекторов по картинам в секунду → award критериев
 *       напрямую при установке картины (вариант читается из сущности, без NBT).</li>
 *   <li>Full Stomach — {@code @a[nbt={foodLevel:20,...}]} (сериализация NBT
 *       игроков каждую секунду) → чтение полей FoodData.</li>
 *   <li>Unwanted Passenger / Stay Underwater / Captain America — пер-секундные
 *       per-player функции датапака → состояния в Java-картах.</li>
 * </ul>
 *
 * <p>Награды выдаются через award() всех критериев ачивки — семантика
 * {@code advancement grant ... only} (награды датапака срабатывают так же).
 * Все проверки null-безопасны: если пак не установлен, код молчит.</p>
 */
public final class StardustBacapTuning {
    private StardustBacapTuning() {}

    private static final String ADV_THREE_PIGS = "blazeandcave:animal/the_three_little_pigs";
    private static final String ADV_BEEF_MOOVER = "blazeandcave:animal/beef_moover";
    private static final String ADV_CHICK_BUFFET = "blazeandcave:animal/chick_buffet";
    private static final String ADV_FAMILY_REUNION = "blazeandcave:monsters/family_reunion";
    private static final String ADV_BONE_TO_PARTY = "blazeandcave:monsters/bone_to_party";
    private static final String ADV_ANIMAL_KINGDOM = "blazeandcave:animal/animal_kingdom";
    private static final String ADV_COUNTING_SHEEP = "blazeandcave:animal/counting_sheep";
    private static final String ADV_CREAKING = "blazeandcave:biomes/le_creak_cest_chic";
    private static final String ADV_HOUSE_OF_FREAKS = "blazeandcave:monsters/house_of_freaks";
    private static final String ADV_OVERWARDEN = "blazeandcave:challenges/overwarden";
    private static final String ADV_SPLATFEST = "blazeandcave:redstone/splatfest";
    private static final String ADV_COPPER_OVERLORD = "blazeandcave:mining/copper_golem_overlord";
    private static final String ADV_FULL_STOMACH = "blazeandcave:farming/full_stomach";
    private static final String ADV_FREE_DIVER = "blazeandcave:biomes/free_diver";
    private static final String ADV_SLEEP_FISHES = "blazeandcave:biomes/sleep_with_the_fishes";
    private static final String ADV_CAPTAIN_AMERICA = "blazeandcave:biomes/captain_america";
    private static final String ADV_UNWANTED_PASSENGER = "blazeandcave:monsters/unwanted_passenger";
    private static final String ADV_ART_GALLERY = "blazeandcave:building/art_gallery";

    private static final TagKey<net.minecraft.world.level.block.Block> UNDERWATER_BLOCKS =
            TagKey.create(net.minecraft.core.registries.Registries.BLOCK,
                    Identifier.fromNamespaceAndPath("blazeandcave", "underwater_blocks"));
    private static final TagKey<net.minecraft.world.level.block.Block> NON_UNDERWATER_BLOCKS =
            TagKey.create(net.minecraft.core.registries.Registries.BLOCK,
                    Identifier.fromNamespaceAndPath("blazeandcave", "non_underwater_blocks"));
    private static final TagKey<net.minecraft.world.item.Item> FREEZE_IMMUNE =
            TagKey.create(net.minecraft.core.registries.Registries.ITEM,
                    Identifier.withDefaultNamespace("freeze_immune_wearables"));

    /** Riddle Me This, третья строка: rideable-мобы из датапак-тега. */
    private static final TagKey<net.minecraft.world.entity.EntityType<?>> PLAYER_RIDEABLE_MOBS =
            TagKey.create(net.minecraft.core.registries.Registries.ENTITY_TYPE,
                    Identifier.fromNamespaceAndPath("blazeandcave", "player_rideable_mobs"));

    /** Счётчики сантиметров третьей строки (создаёт start_timers датапака). */
    private static final String[] THIRD_LINE_OBJECTIVES = {
            "bac_third_line_horse", "bac_third_line_pig", "bac_third_line_strider",
            "bac_third_line_happy_ghast", "bac_third_line_nautilus"
    };

    /** Радиусы как в датапаке (distance=..N). */
    private static final double R8 = 8, R10 = 10, R16 = 16, R32 = 32, R40 = 40, R48 = 48, R100 = 100;

    /** Animal Kingdom: все 41 тип животных в радиусе 32 (как в check/animal_kingdom). */
    private static final String[] ANIMAL_KINGDOM_TYPES = {
            "axolotl", "bat", "cat", "chicken", "cod", "cow", "donkey", "fox", "frog",
            "glow_squid", "horse", "mooshroom", "mule", "ocelot", "parrot", "pig",
            "pufferfish", "rabbit", "salmon", "sheep", "squid", "strider", "tadpole",
            "tropical_fish", "turtle", "bee", "dolphin", "goat", "llama", "panda",
            "polar_bear", "wolf", "hoglin", "camel", "sniffer", "skeleton_horse",
            "armadillo", "nautilus", "zombie_nautilus", "zombie_horse", "camel_husk"
    };

    /** Family Reunion: для каждого типа нужен взрослый И младенец в радиусе 10. */
    private static final String[] FAMILY_REUNION_TYPES = {
            "husk", "zombie_villager", "drowned", "zombified_piglin", "zombie"
    };

    /** Bone to Party: все 7 типов в радиусе 10. */
    private static final String[] BONE_TO_PARTY_TYPES = {
            "skeleton_horse", "wither", "parched", "stray", "bogged", "wither_skeleton", "skeleton"
    };

    /** Медный комплект для Copper Golem Overlord (замена predicate full_copper_armor). */
    private static final Identifier[] COPPER_ARMOR = {
            Identifier.withDefaultNamespace("copper_helmet"),
            Identifier.withDefaultNamespace("copper_chestplate"),
            Identifier.withDefaultNamespace("copper_leggings"),
            Identifier.withDefaultNamespace("copper_boots")
    };

    // --- Per-player состояния (замена скорбордов датапака) ---
    private static final Map<UUID, Integer> UNDERWATER_COUNT = new HashMap<>();
    private static final Map<UUID, Integer> CAPTAIN_COUNT = new HashMap<>();
    private static final Map<UUID, Integer> PASSENGER_COUNT = new HashMap<>();
    private static final Map<UUID, UUID> PASSENGER_MOUNT = new HashMap<>();

    public static void init() {
        // Стрелки/облака: теги при загрузке сущности (замена пер-тик сканов tick_timer).
        ServerEntityEvents.ENTITY_LOAD.register((entity, level) -> {
            if (level.isClientSide()) return;
            onEntityLoad(entity, level);
        });

        // Каждую секунду: reunion-сканы, счётчики, полные желудки, подводные/порошковые/жокеи.
        ServerTickEvents.END_SERVER_TICK.register(server -> {
            if (server.getTickCount() % 20 != 0) return;
            for (var player : server.getPlayerList().getPlayers()) {
                if (player.isSpectator()) continue;
                tickSecond(server, player);
            }
        });

        // Art Gallery: игрок кликнул картиной — на следующий тик считаем картины рядом.
        UseBlockCallback.EVENT.register((player, level, hand, hit) -> {
            if (level.isClientSide() || !(player instanceof ServerPlayer sp)) {
                return InteractionResult.PASS;
            }
            if (!isPaintingItem(sp.getMainHandItem()) && !isPaintingItem(sp.getOffhandItem())) {
                return InteractionResult.PASS;
            }
            MinecraftServer server = sp.level().getServer();
            if (server == null) return InteractionResult.PASS;
            // Картина появится после ванильной обработки — проверяем на следующий тик.
            server.submit(() -> checkPaintings(sp));
            return InteractionResult.PASS;
        });
    }

    public static void onPlayerDisconnect(UUID playerId) {
        UNDERWATER_COUNT.remove(playerId);
        CAPTAIN_COUNT.remove(playerId);
        PASSENGER_COUNT.remove(playerId);
        PASSENGER_MOUNT.remove(playerId);
    }

    // ------------------------------------------------------------------
    // ENTITY_LOAD: замена пер-тик сканов tick_timer
    // ------------------------------------------------------------------

    private static void onEntityLoad(Entity entity, Level level) {
        // Dimension Penetration: тег измерения на стрелке (идемпотентно, как dimpen_tag).
        // Оригинал: @e[type=arrow] — только arrow (не spectral/trident).
        if (isType(entity, "arrow")) {
            var dim = level.dimension();
            if (dim == Level.OVERWORLD) entity.addTag("dimpen_overworld");
            else if (dim == Level.NETHER) entity.addTag("dimpen_nether");
            else if (dim == Level.END) entity.addTag("dimpen_end");
            return;
        }

        // Gas: облако без dragon_breath-частицы создано игроком (семантика check/aec).
        if (entity instanceof AreaEffectCloud cloud) {
            if (cloud.getParticle().getType() != ParticleTypes.DRAGON_BREATH) {
                entity.addTag("aec_player_created");
            }
            entity.addTag("aec_checked");
        }
    }

    private static boolean isPaintingItem(ItemStack stack) {
        return !stack.isEmpty() && stack.getItem() == Items.PAINTING;
    }

    // ------------------------------------------------------------------
    // Секундный тикер: замена дорогих @e-сканов one_second_timer
    // ------------------------------------------------------------------

    private static void tickSecond(MinecraftServer server, ServerPlayer player) {
        List<Entity> nearby = gatherNearby(player);

        checkReunions(player, nearby);
        checkAnimalKingdom(player, nearby);
        checkCounters(server, player, nearby);
        checkFullStomach(player);
        checkStayUnderwater(player);
        checkCaptainAmerica(player);
        checkUnwantedPassenger(player);
        checkThirdLine(server, player);
    }

    // --- Riddle Me This, третья строка ---

    /**
     * Сброс прогресса третьей строки загадки: счётчики сантиметров верховой
     * езды (bac_third_line_*) копятся, только пока игрок верхом на
     * перевёрнутом (Dinnerbone/Grumm) rideable-мобе. Датапак делал это
     * predicate-ом с NBT-сериализацией каждый второй тик — здесь дешёвая
     * проверка vehicle и его имени без NBT.
     *
     * <p>Накопление (vanilla-статистика) и выдача критерия (location
     * trigger) остаются ванильными, как и в датапаке.</p>
     */
    private static void checkThirdLine(MinecraftServer server, ServerPlayer player) {
        Entity vehicle = player.getVehicle();
        if (isFlippedRideable(vehicle)) {
            return;
        }
        var scoreboard = server.getScoreboard();
        for (String objectiveName : THIRD_LINE_OBJECTIVES) {
            var objective = scoreboard.getObjective(objectiveName);
            if (objective == null) {
                continue; // датапак не создал счётчик — сбрасывать нечего
            }
            scoreboard.getOrCreatePlayerScore(player, objective).set(0);
        }
    }

    /** Перевёрнутый rideable-моб: тег #blazeandcave:player_rideable_mobs + имя Dinnerbone/Grumm. */
    private static boolean isFlippedRideable(Entity vehicle) {
        if (vehicle == null) {
            return false;
        }
        var holder = net.minecraft.core.registries.BuiltInRegistries.ENTITY_TYPE
                .wrapAsHolder(vehicle.getType());
        if (!holder.is(PLAYER_RIDEABLE_MOBS)) {
            return false;
        }
        Component name = vehicle.getCustomName();
        if (name == null) {
            return false;
        }
        String text = name.getString();
        return "Dinnerbone".equals(text) || "Grumm".equals(text);
    }

    /** Один radius-100 запрос на игрока в секунду вместо ~25 селектор-сканов. */
    private static List<Entity> gatherNearby(ServerPlayer player) {
        Level level = player.level();
        AABB box = player.getBoundingBox().inflate(R100);
        List<Entity> found = level.getEntities(player, box, e -> e.isAlive());
        return found != null ? found : List.of();
    }

    private static List<Entity> within(List<Entity> nearby, ServerPlayer player, double radius) {
        double r2 = radius * radius;
        List<Entity> out = new ArrayList<>();
        for (Entity e : nearby) {
            if (e.distanceToSqr(player) <= r2) out.add(e);
        }
        return out;
    }

    private static boolean isType(Entity e, String id) {
        var key = net.minecraft.core.registries.BuiltInRegistries.ENTITY_TYPE.getKey(e.getType());
        return key != null && Identifier.withDefaultNamespace(id).equals(key);
    }

    private static boolean anyType(List<Entity> list, String id) {
        for (Entity e : list) {
            if (isType(e, id)) return true;
        }
        return false;
    }

    // --- Reunion-ачивки ---

    private static void checkReunions(ServerPlayer player, List<Entity> nearby) {
        List<Entity> r10 = within(nearby, player, R10);

        // The Three Little Pigs / Beef Moover / Chick Buffet: тёплый+холодный+умеренный вариант.
        if (anyVariant(r10, Pig.class, PigVariants.COLD) && anyVariant(r10, Pig.class, PigVariants.WARM)
                && anyVariant(r10, Pig.class, PigVariants.TEMPERATE)) {
            award(player, ADV_THREE_PIGS);
        }
        if (anyVariant(r10, Cow.class, CowVariants.COLD) && anyVariant(r10, Cow.class, CowVariants.WARM)
                && anyVariant(r10, Cow.class, CowVariants.TEMPERATE)) {
            award(player, ADV_BEEF_MOOVER);
        }
        if (anyVariant(r10, Chicken.class, ChickenVariants.COLD) && anyVariant(r10, Chicken.class, ChickenVariants.WARM)
                && anyVariant(r10, Chicken.class, ChickenVariants.TEMPERATE)) {
            award(player, ADV_CHICK_BUFFET);
        }

        // Family Reunion: для каждого из 5 типов — взрослый И младенец.
        boolean family = true;
        for (String type : FAMILY_REUNION_TYPES) {
            boolean adult = false, baby = false;
            for (Entity e : r10) {
                if (isType(e, type)) {
                    if (isBaby(e)) baby = true; else adult = true;
                }
            }
            if (!adult || !baby) { family = false; break; }
        }
        if (family) award(player, ADV_FAMILY_REUNION);

        // Bone to Party: все 7 типов в радиусе 10.
        boolean bone = true;
        for (String type : BONE_TO_PARTY_TYPES) {
            if (!anyType(r10, type)) { bone = false; break; }
        }
        if (bone) award(player, ADV_BONE_TO_PARTY);
    }

    private static boolean isBaby(Entity e) {
        if (e instanceof AgeableMob a) return a.isBaby();
        if (e instanceof Zombie z) return z.isBaby();
        return false;
    }

    private static <T extends Entity> boolean anyVariant(List<Entity> list, Class<T> clazz,
            net.minecraft.resources.ResourceKey<?> variant) {
        for (Entity e : list) {
            if (clazz.isInstance(e)) {
                // Pig/Cow/Chicken имеют getVariant() с разными типами — сравниваем ключи.
                var holderKey = variantHolderKey(e);
                if (variant.equals(holderKey)) return true;
            }
        }
        return false;
    }

    /** Ключ варианта сущности (works для Pig/Cow/Chicken — у всех Holder-based getVariant()). */
    private static net.minecraft.resources.ResourceKey<?> variantHolderKey(Entity e) {
        if (e instanceof Pig pig) return pig.getVariant().unwrapKey().orElse(null);
        if (e instanceof Cow cow) return cow.getVariant().unwrapKey().orElse(null);
        if (e instanceof Chicken chicken) return chicken.getVariant().unwrapKey().orElse(null);
        return null;
    }

    private static void checkAnimalKingdom(ServerPlayer player, List<Entity> nearby) {
        List<Entity> r32 = within(nearby, player, R32);
        for (String type : ANIMAL_KINGDOM_TYPES) {
            if (!anyType(r32, type)) return;
        }
        award(player, ADV_ANIMAL_KINGDOM);
    }

    // --- Счётчики (замена advancement/count/*) ---

    private static void checkCounters(MinecraftServer server, ServerPlayer player, List<Entity> nearby) {
        // Counting Sheep (..16, 100)
        if (notDone(player, ADV_COUNTING_SHEEP)) {
            int sheep = 0;
            for (Entity e : within(nearby, player, R16)) {
                if (isType(e, "sheep")) sheep++;
            }
            if (sheep >= 100) award(player, ADV_COUNTING_SHEEP);
        }

        // Le creak, c'est chic (..40, 50)
        if (notDone(player, ADV_CREAKING)) {
            int creaking = 0;
            for (Entity e : within(nearby, player, R40)) {
                if (isType(e, "creaking")) creaking++;
            }
            if (creaking >= 50) award(player, ADV_CREAKING);
        }

        // House of Freaks (..16, 5) и Overwarden (..100, 50)
        boolean needFreaks = notDone(player, ADV_HOUSE_OF_FREAKS);
        boolean needOver = notDone(player, ADV_OVERWARDEN);
        if (needFreaks || needOver) {
            int close = 0, far = 0;
            for (Entity e : nearby) {
                if (!isType(e, "warden")) continue;
                if (e.distanceToSqr(player) <= R16 * R16) close++;
                far++;
            }
            if (needFreaks && close >= 5) award(player, ADV_HOUSE_OF_FREAKS);
            if (needOver && far >= 50) award(player, ADV_OVERWARDEN);
        }

        // Splatfest (яйца ..48, по 100 каждого цвета; очки цвета ставит датапак eggs_tag)
        if (notDone(player, ADV_SPLATFEST)) {
            var objective = server.getScoreboard().getObjective("bac_splatfest_egg");
            if (objective != null) {
                int white = 0, brown = 0, blue = 0;
                for (Entity e : within(nearby, player, R48)) {
                    if (!isType(e, "egg")) continue;
                    int color = server.getScoreboard().getOrCreatePlayerScore(e, objective).get();
                    if (color == 1) white++;
                    else if (color == 2) brown++;
                    else if (color == 3) blue++;
                }
                if (white >= 100 && brown >= 100 && blue >= 100) award(player, ADV_SPLATFEST);
            }
        }

        // Copper Golem Overlord (..10, 10 + полная медная броня)
        if (notDone(player, ADV_COPPER_OVERLORD)) {
            int golems = 0;
            for (Entity e : within(nearby, player, R10)) {
                if (isType(e, "copper_golem")) golems++;
            }
            if (golems >= 10 && hasArmor(player, COPPER_ARMOR)) award(player, ADV_COPPER_OVERLORD);
        }
    }

    private static boolean hasArmor(ServerPlayer player, Identifier[] ids) {
        // Порядок values() — FEET..HEAD, поэтому мапим по слоту явно, а не по индексу.
        return isArmorPiece(player, EquipmentSlot.HEAD, ids[0])
                && isArmorPiece(player, EquipmentSlot.CHEST, ids[1])
                && isArmorPiece(player, EquipmentSlot.LEGS, ids[2])
                && isArmorPiece(player, EquipmentSlot.FEET, ids[3]);
    }

    private static boolean isArmorPiece(ServerPlayer player, EquipmentSlot slot, Identifier id) {
        return player.getItemBySlot(slot).typeHolder().is(id);
    }

    // --- Per-player per-second логика (замена функций датапака) ---

    private static void checkFullStomach(ServerPlayer player) {
        // Оригинал: @a[nbt={foodLevel:20,foodSaturationLevel:20.0f}] — NBT-сериализация игрока.
        FoodData food = player.getFoodData();
        if (food.getFoodLevel() == 20 && food.getSaturationLevel() >= 20.0f) {
            award(player, ADV_FULL_STOMACH);
        }
    }

    private static void checkStayUnderwater(ServerPlayer player) {
        UUID id = player.getUUID();
        Level level = player.level();
        BlockPos feet = player.blockPosition();
        BlockState feetState = level.getBlockState(feet);
        // ~ ~1.7 ~ из датапака: блок на floor(y + 1.7), не feet.above().
        BlockState headState = level.getBlockState(
                BlockPos.containing(player.getX(), player.getY() + 1.7, player.getZ()));

        if (feetState.is(UNDERWATER_BLOCKS, s -> true) && !headState.is(NON_UNDERWATER_BLOCKS, s -> true)) {
            int count = UNDERWATER_COUNT.merge(id, 1, Integer::sum);
            if (count >= 120) award(player, ADV_FREE_DIVER);
            if (count >= 1200) award(player, ADV_SLEEP_FISHES);
        } else {
            UNDERWATER_COUNT.remove(id);
        }
    }

    private static void checkCaptainAmerica(ServerPlayer player) {
        UUID id = player.getUUID();
        Level level = player.level();
        BlockPos feet = player.blockPosition();
        boolean inSnow = level.getBlockState(feet).getBlock() == Blocks.POWDER_SNOW
                && level.getBlockState(feet.above()).getBlock() == Blocks.POWDER_SNOW;

        if (!inSnow || hasFreezeImmuneArmor(player)) {
            CAPTAIN_COUNT.remove(id);
            return;
        }
        int count = CAPTAIN_COUNT.merge(id, 1, Integer::sum);
        if (count >= 1200) award(player, ADV_CAPTAIN_AMERICA);
    }

    private static boolean hasFreezeImmuneArmor(ServerPlayer player) {
        for (EquipmentSlot slot : EquipmentSlot.values()) {
            if (slot.getType() != EquipmentSlot.Type.HUMANOID_ARMOR) continue;
            if (player.getItemBySlot(slot).typeHolder().is(FREEZE_IMMUNE)) return true;
        }
        return false;
    }

    private static void checkUnwantedPassenger(ServerPlayer player) {
        UUID id = player.getUUID();
        Entity vehicle = player.getVehicle();

        boolean riding = vehicle != null && isType(vehicle, "camel_husk")
                && vehicle.getPassengers().stream().anyMatch(p -> isType(p, "parched"));
        if (!riding) {
            PASSENGER_COUNT.remove(id);
            PASSENGER_MOUNT.remove(id);
            return;
        }
        UUID mountId = vehicle.getUUID();
        if (!mountId.equals(PASSENGER_MOUNT.get(id))) {
            // Смена верблюда — счётчик заново (семантика unwanted_passenger_fail).
            PASSENGER_MOUNT.put(id, mountId);
            PASSENGER_COUNT.put(id, 1);
        } else {
            PASSENGER_COUNT.merge(id, 1, Integer::sum);
        }
        if (PASSENGER_COUNT.get(id) >= 30) award(player, ADV_UNWANTED_PASSENGER);
    }

    // --- Art Gallery (замена 46 NBT-селекторов в check/paintings) ---

    private static void checkPaintings(ServerPlayer player) {
        if (!player.isAlive() || player.isRemoved()) return;
        // distance=..8 — от позиции игрока (точки), не от bounding box.
        var center = player.position();
        AABB radius = new AABB(center, center).inflate(R8);
        List<Painting> paintings = player.level().getEntities(
                EntityTypeTestHolder.PAINTING, radius, p -> true);
        if (paintings.isEmpty()) return;

        MinecraftServer server = player.level().getServer();
        if (server == null) return;
        var holder = server.getAdvancements().get(Identifier.parse(ADV_ART_GALLERY));
        if (holder == null) return;
        var criteria = holder.value().criteria();
        if (player.getAdvancements().getOrStartProgress(holder).isDone()) return;

        for (Painting painting : paintings) {
            var variantKey = painting.getVariant().unwrapKey().orElse(null);
            if (variantKey == null) continue;
            String criterion = variantKey.identifier().getPath();
            if (criteria.containsKey(criterion)) {
                player.getAdvancements().award(holder, criterion);
            }
        }
    }

    /** Константа для getEntities с EntityTypeTest (аналог getEntitiesOfClass). */
    private static final class EntityTypeTestHolder {
        static final net.minecraft.world.level.entity.EntityTypeTest<Entity, Painting> PAINTING =
                net.minecraft.world.level.entity.EntityTypeTest.forClass(Painting.class);
    }

    // ------------------------------------------------------------------
    // Награды: семантика advancement grant ... only
    // ------------------------------------------------------------------

    private static boolean notDone(ServerPlayer player, String advId) {
        MinecraftServer server = player.level().getServer();
        if (server == null) return false;
        var holder = server.getAdvancements().get(Identifier.parse(advId));
        if (holder == null) return false;
        return !player.getAdvancements().getOrStartProgress(holder).isDone();
    }

    /** Выдаёт ачивку целиком (все критерии) — как advancement grant ... only. */
    private static void award(ServerPlayer player, String advId) {
        MinecraftServer server = player.level().getServer();
        if (server == null) return;
        var holder = server.getAdvancements().get(Identifier.parse(advId));
        if (holder == null) return; // пак не установлен — молчим
        var progress = player.getAdvancements().getOrStartProgress(holder);
        if (progress.isDone()) return;
        for (String criterion : holder.value().criteria().keySet()) {
            player.getAdvancements().award(holder, criterion);
        }
    }
}
