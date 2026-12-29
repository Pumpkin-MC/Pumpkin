macro_rules! sdk_exports {
    (types attributes) => {
        pub use $crate::host::attributes:: { Attribute, ModifierOperation,
        AttributeModifier };
    };
    (attributes) => {
        sdk_exports!(types attributes);
    };
    (types common) => {
        pub use $crate::host::common:: { RawTextComponent, Position,
        InexpressibleHostType, NbtEntry, NbtTag, NbtTree, BlockPos, Hand, GameMode,
        NamedColor, RgbColor, ArgbColor, ClickType, EntityPose, Locale };
    };
    (common) => {
        sdk_exports!(types common);
    };
    (types text) => {
        pub use $crate::host::text:: { TextComponent };
    };
    (text) => {
        sdk_exports!(types text);
    };
    (types advancement) => {
        pub use $crate::host::advancement:: { FrameType, AdvancementDisplay,
        AdvancementInfo, AdvancementProgress };
    };
    (advancement) => {
        sdk_exports!(types advancement);
    };
    (types data_components) => {
        pub use $crate::host::data_components:: { DataComponent };
    };
    (data_components) => {
        sdk_exports!(types data_components);
    };
    (types enchantments) => {
        pub use $crate::host::enchantments:: { AttributeModifierSlot, Enchantment,
        CustomEnchantment, EnchantmentManager };
    };
    (enchantments) => {
        sdk_exports!(types enchantments);
    };
    (types item_stack) => {
        pub use $crate::host::item_stack:: { EnchantmentValue, CustomEnchantmentValue,
        ItemAttributeModifier, DataComponentValue, ItemStack };
    };
    (item_stack) => {
        sdk_exports!(types item_stack); pub use $crate::host::item_stack:: {
        is_item_in_tag, get_items_in_tag, get_item_tags };
    };
    (types inventory) => {
        pub use $crate::host::inventory:: { SlotChange, InventoryTransfer,
        TransactionError, Inventory, PlayerInventory };
    };
    (inventory) => {
        sdk_exports!(types inventory);
    };
    (types block_entity) => {
        pub use $crate::host::block_entity:: { DyeColor, SignText, BannerBlockEntity,
        BarrelBlockEntity, BeaconBlockEntity, BedBlockEntity, BeehiveBlockEntity,
        BellBlockEntity, BlastingFurnaceBlockEntity, BlockEntity,
        BrewingStandBlockEntity, BrushableBlockBlockEntity,
        CalibratedSculkSensorBlockEntity, CampfireBlockEntity, ChestBlockEntity,
        ChiseledBookshelfBlockEntity, CommandBlockEntity, ComparatorBlockEntity,
        ConduitBlockEntity, ContainerBlockEntity, CopperGolemStatueBlockEntity,
        CrafterBlockEntity, CreakingHeartBlockEntity, DaylightDetectorBlockEntity,
        DecoratedPotBlockEntity, DispenserBlockEntity, DropperBlockEntity,
        EnchantingTableBlockEntity, EndGatewayBlockEntity, EndPortalBlockEntity,
        EnderChestBlockEntity, FurnaceBlockEntity, HangingSignBlockEntity,
        HopperBlockEntity, JigsawBlockEntity, JukeboxBlockEntity, LecternBlockEntity,
        MapBlockEntity, MobSpawnerBlockEntity, PistonBlockEntity,
        PotentSulfurBlockEntity, SculkCatalystBlockEntity, SculkSensorBlockEntity,
        SculkShriekerBlockEntity, ShelfBlockEntity, ShulkerBoxBlockEntity,
        SignBlockEntity, SkullBlockEntity, SmokerBlockEntity, StructureBlockBlockEntity,
        TestBlockBlockEntity, TestInstanceBlockBlockEntity, TrappedChestBlockEntity,
        TrialSpawnerBlockEntity, VaultBlockEntity, BlockEntityType };
    };
    (block_entity) => {
        sdk_exports!(types block_entity);
    };
    (types damage_types) => {
        pub use $crate::host::damage_types:: { DamageType };
    };
    (damage_types) => {
        sdk_exports!(types damage_types);
    };
    (types entity_statuses) => {
        pub use $crate::host::entity_statuses:: { EntityStatus };
    };
    (entity_statuses) => {
        sdk_exports!(types entity_statuses);
    };
    (types forms) => {
        pub use $crate::host::forms:: { ImageType, FormImage, SimpleFormButton,
        SimpleForm, ModalForm, CustomFormElement, CustomForm, Form };
    };
    (forms) => {
        sdk_exports!(types forms);
    };
    (types screens) => {
        pub use $crate::host::screens:: { Screen };
    };
    (screens) => {
        sdk_exports!(types screens);
    };
    (types uuid) => {
        pub use $crate::host::uuid:: { Uuid };
    };
    (uuid) => {
        sdk_exports!(types uuid); pub use $crate::host::uuid:: { generate, parse,
        to_string };
    };
    (types gui) => {
        pub use $crate::host::gui:: { SlotAccess, SlotPolicy, DisplayItem, DisplayPatch,
        SlotDisplayPatch, ViewError, ViewSlot, Gui, InventoryView };
    };
    (gui) => {
        sdk_exports!(types gui);
    };
    (types java_dialogs) => {
        pub use $crate::host::java_dialogs:: { DialogType, DialogBody, DialogInputBool,
        DialogInputText, DialogInputNumberRange, DialogInputSingleOption, DialogInput,
        AfterAction, CustomClickAction, Action, ActionButton, LinkType, LinkLabel, Link,
        Dialog };
    };
    (java_dialogs) => {
        sdk_exports!(types java_dialogs);
    };
    (types particles) => {
        pub use $crate::host::particles:: { Particle };
    };
    (particles) => {
        sdk_exports!(types particles);
    };
    (types permission) => {
        pub use $crate::host::permission:: { PermissionLevel, PermissionDefault,
        PermissionChild, Permission };
    };
    (permission) => {
        sdk_exports!(types permission);
    };
    (types sounds) => {
        pub use $crate::host::sounds:: { SoundCategory, Sound };
    };
    (sounds) => {
        sdk_exports!(types sounds);
    };
    (types statistics) => {
        pub use $crate::host::statistics:: { StatisticCategory, CustomStatistic };
    };
    (statistics) => {
        sdk_exports!(types statistics);
    };
    (types status_effect) => {
        pub use $crate::host::status_effect:: { StatusEffectType, StatusEffectInstance };
    };
    (status_effect) => {
        sdk_exports!(types status_effect);
    };
    (types biomes) => {
        pub use $crate::host::biomes:: { Biome };
    };
    (biomes) => {
        sdk_exports!(types biomes);
    };
    (types entity_types) => {
        pub use $crate::host::entity_types:: { EntityType };
    };
    (entity_types) => {
        sdk_exports!(types entity_types);
    };
    (types game_rules) => {
        pub use $crate::host::game_rules:: { GameRule, GameRuleValue };
    };
    (game_rules) => {
        sdk_exports!(types game_rules);
    };
    (types scoreboard) => {
        pub use $crate::host::scoreboard:: { RenderType, NumberFormat, DisplaySlot,
        NametagVisibility, CollisionRule, TeamSettings, BedrockSortOrder,
        BedrockDisplaySlot, BedrockScoreboard, Scoreboard };
    };
    (scoreboard) => {
        sdk_exports!(types scoreboard);
    };
    (types world) => {
        pub use $crate::host::world:: { ExplosionInteraction, WorldDifficulty,
        HeightmapType, WorldSpawnLocation, BlockDirection, RaycastResult,
        RayTraceBlockResult, PistonBehavior, BlockFlags, Flammable, BoundingBox,
        NoteblockInstrument, BlockState, Block, BlockStateId, BlockStateInfo, PhaseMode,
        OverlayPhases, GeneratorPhases, EquipmentSlot, BuiltinAiGoal, PathNodeType,
        DyeColor, VillagerProfession, SheepData, WolfData, CatData, VillagerData,
        CreeperData, SlimeData, EndermanData, IronGolemData, FoxData, AgeableData,
        ZombieData, ShulkerData, MobData, Entity, RayTraceEntityResult, World, Chunk,
        WorldBorder, LivingEntity, Mob };
    };
    (world) => {
        sdk_exports!(types world); pub use $crate::host::world:: { resolve_block_state,
        block_state_to_info, get_block_by_id, get_block_by_name, get_all_blocks,
        get_all_block_names, get_block_count, get_block_state_count,
        get_states_for_block, get_states_for_block_id, get_state_ids_for_block_id,
        get_block_properties, get_block_from_state_id, get_block_from_state,
        get_default_state_from_block, get_default_state_from_block_id,
        get_block_state_by_id, is_block_in_tag, is_block_id_in_tag, get_blocks_in_tag,
        get_block_ids_in_tag, get_block_tags, is_entity_type_in_tag,
        get_entity_types_in_tag, get_entity_type_tags };
    };
    (types bedrock_packets) => {
        pub use $crate::host::bedrock_packets:: { ActorEventId, SActorEvent,
        AnimateAction, ActorSwingSource, SAnimate, SBlockActorData, SBlockPickRequest,
        SClientCacheBlobStatus, SClientCacheStatus, CommandOriginData, SCommandRequest,
        SContainerClose, SCursorItemDrag, SDisconnect, SEmote, SEmoteList, Action,
        SInteract, InventoryActionSource, LegacySetItemSlot, HandSlot, StackRequestItem,
        ItemStackRequestActionCreate, ItemStackRequestActionBeaconPayment,
        ItemStackRequestActionMineBlock, ItemStackRequestActionCraftRecipe,
        ItemStackRequestActionCraftRecipeAuto, ItemStackRequestActionCraftCreative,
        ItemStackRequestActionOptional, ItemStackRequestActionGrindstone,
        ItemStackRequestActionLoom, ItemStackRequestActionCraftDiscPress,
        ItemStackRequestActionCraftResultsDeprecated, LoadingScreenPacketType,
        SLoadingScreen, SLogin, LoginSkinAnimation, LoginPersonaPiece,
        LoginPersonaPieceTintColour, ClientData, SModalFormResponse,
        SPacketViolationWarning, PlayerActionType, SPlayerAction, PlayerBlockAction,
        InputMode, PlayMode, InteractionModel, InputData, SPlayerHotbar,
        AudioContentRegistrationEntry, SRegisterAudioContent, AbilityValue,
        SRequestAbility, SRequestChunkRadius, SRequestNetworkSettings,
        SResourcePackChunkRequest, SResourcePackClientResponse, RespawnState, SRespawn,
        SSetLocalPlayerAsInitialized, SSetPlayerInventoryOptions, SStonecutterSetRecipe,
        SSubClientLogin, TextPacketType, SText, SyncedAttribute, EnumData,
        ChainedSubcommandRelationship, ChainedSubcommandData, ParamData, OverloadData,
        SoftEnumData, ConstrainedValueData, CBlockActorData, CBlockEvent, CBossEvent,
        CChangeDimension, CChunkRadiusUpdated, MissingBlobData, CClientCacheMissResponse,
        BuildPlatform, GameType, PlayerPermissionLevel, CommandPermissionLevel,
        CommandData, CAvailableCommands, SerializedAbilitiesDataSerializedLayer,
        SerializedAbilitiesData, ActorLink, CContainerOpen, CContainerSetData,
        CCorrectPlayerMovePrediction, RecipeItemDescriptorItem, RecipeItemDescriptor,
        ItemDescriptorCount, RecipeUnlockRequirement, BedrockSmithingTrimRecipe,
        BedrockPotionMix, BedrockContainerMix, CreativeCategory, CDisconnect, RuleValue,
        GameRule, CGamerulesChanged, ItemData, CItemRegistry, ItemStackResponseSlotInfo,
        CLevelEvent, LevelEvent, CLevelSoundEvent, MatchmakingState,
        MatchmakingStateOptions, CMatchmakingState, CMobEffect, CModalFormRequest,
        CMoveActorAbsolute, CMoveActorDelta, CMovePlayer, CNetworkChunkPublisherUpdate,
        CNetworkSettings, COpenSign, SoundAttachOptions, AudioContentSound,
        CPlayAudioContent, CPlayStatus, CPlayerHotbar, SkinAnimation, PersonaPiece,
        PieceTintColor, Skin, PlayerListEntry, CPlayerList, CRemoveActor,
        CRemoveObjective, CResourcePackChunkData, CResourcePackDataInfo, PackInstanceId,
        PackIdVersion, PackInfoData, CResourcePacksInfo, MetadataValue, PropertySyncData,
        CSetActorData, CSetActorLink, CSetActorMotion, CSetDifficulty,
        CSetDisplayObjective, CSetHealth, PassengerOfBlockEmote, PassengerOfBlockData,
        CAddActor, CSetPassengerOfBlock, CSetPlayerGameType, ScoreEntry, CSetScore,
        SpawnPositionType, CSetSpawnPosition, CSetTime, TitleType, CSetTitle,
        CShowCredits, ManagedChatJoinInfo, GatheringJoinInfo, StoreEntryPointInfo,
        PresenceInfo, ServerJoinInformation, ServerTelemetryData, ExperimentToggle,
        Experiments, CResourcePackStackPacket, GamePublishSetting, LevelSettings,
        BlockProperty, CStartGame, CStonecutterSetRecipe, CTakeItemActor, CTransfer,
        CUpdateAbilities, Ability, AttributeModifier, AttributeData, CUpdateAttributes,
        CUpdateBlock, CUpdateEquip, CUpdateTrade, NetworkItemDescriptor, InventoryAction,
        UseItemTransactionData, UseItemOnEntityTransactionData,
        ReleaseItemTransactionData, TransactionData, SInventoryTransaction,
        PlayerUseItemTransactionData, PlayerInventoryAction, BedrockShapelessRecipe,
        BedrockShapedRecipe, BedrockRecipe, BedrockSmithingTransformRecipe,
        BedrockDynamicRecipes, CCraftingDataFiltered, CCraftingData,
        CreativeGroupInfoPayload, CreativeItemEntryPayload, CCreativeContent,
        ItemStackWrapper, CAddItemActor, NetworkItemStackDescriptor, SMobEquipment,
        CAddPlayer, CMobArmorEquipment, CMobEquipment, ContainerName, FullContainerName,
        ItemStackRequestSlotInfo, ItemStackRequestActionTake,
        ItemStackRequestActionPlace, ItemStackRequestActionSwap,
        ItemStackRequestActionDrop, ItemStackRequestActionDestroy,
        ItemStackRequestActionConsume, ItemStackRequestAction, ItemStackRequest,
        SItemStackRequest, SPlayerAuthInput, CInventoryContent, CInventorySlot,
        ItemStackResponseContainerInfo, ItemStackResponseInfo, CItemStackResponse,
        NetworkItemStack, ServerboundPacket, ClientboundPacket };
    };
    (bedrock_packets) => {
        sdk_exports!(types bedrock_packets);
    };
    (types java_packets) => {
        pub use $crate::host::java_packets:: { ConfigSClientInformationConfig,
        ConfigSConfigCookieResponse, ConfigSCustomClickAction, ConfigSKeepAlive,
        ConfigSKnownPacks, ConfigSPluginMessage, ConfigSConfigPong,
        ResourcePackResponseResult, ConfigSConfigResourcePack, LoginSLoginCookieResponse,
        SEncryptionResponseRsa, SEncryptionResponseKeyExchange, SEncryptionResponse,
        LoginSLoginStart, LoginSLoginPluginResponse, SAttack, SBlockEntityTagQuery,
        SBundleItemSelected, SChangeDifficulty, SChangeGameMode, SChatAck, SChatCommand,
        ArgumentSignature, SChatCommandSigned, SChatMessage, SChunkBatch, SlotActionType,
        SClickSlot, SClientCommand, SClientInformationPlay, SCloseContainer,
        SCommandSuggestion, SConfirmTeleport, SContainerButtonClick,
        SContainerSlotStateChanged, SCookieResponse, SCustomClickAction, SCustomPayload,
        SDebugSampleSubscription, SDebugSubscriptionRequest, SEditBook, SEntityTagQuery,
        SInteract, ActionType, SJigsawGenerate, SKeepAlive, SLockDifficulty,
        SMoveVehicle, SPaddleBoat, SPickItemFromBlock, SPickItemFromEntity,
        SPlayPingRequest, SPlaceRecipe, SPlayerAbilities, SPlayerAction, Status, Action,
        SPlayerCommand, SSetPlayerGround, SPlayerInput, SPlayerPosition,
        SPlayerPositionRotation, SPlayerRotation, SPlayerSession, SPlayPong,
        SRecipeBookChangeSettings, SRecipeBookSeenRecipe, SRenameItem,
        PlayResourcePackResult, SPlayResourcePack, SSeenAdvancement, SSelectTrade,
        SSetBeacon, SSetCommandBlock, CommandBlockMode, SSetCommandMinecart,
        SSetCreativeSlot, GameRuleEntry, SSetGameRule, SSetHeldItem, SSetJigsawBlock,
        SSetStructureBlock, TestBlockMode, SSetTestBlock, SSpectateEntity, SSwingArm,
        STeleportToEntity, TestInstanceBlockAction, VarIntVector3,
        TestInstanceBlockStatus, TestInstanceBlockData, STestInstanceBlockAction,
        SUpdateSign, SUseItem, SUseItemOn, StatusSStatusPingRequest,
        ConfigCConfigAddResourcePack, ConfigCCodeOfConduct, ConfigCConfigDisconnect,
        ConfigCCookieRequest, ConfigCConfigCustomReportDetails, ConfigCFeatureFlags,
        ConfigCKnownPacks, ConfigCConfigPing, ConfigCPluginMessage,
        ConfigCConfigPostEffects, ConfigCRegistryData, ConfigCConfigRemoveResourcePack,
        ConfigCConfigServerLinks, ConfigCConfigShowDialog, ConfigCStoreCookie,
        ConfigCTransfer, ConfigCUpdateTags, LoginCApplyOptions, LoginCLoginCookieRequest,
        CEncryptionRequest, LoginCLoginDisconnect, LoginCLoginPluginRequest,
        LoginCSetCompression, CAcknowledgeBlockChange, CActionBar, CAddEntityMotion,
        CAddResourcePack, Statistic, CAwardStats, CSetBlockDestroyStage,
        CBlockEntityData, CBlockEvent, CBlockUpdate, BosseventActionAdd,
        BosseventActionUpdateStyle, BosseventAction, CBossEvent, CCenterChunk,
        CChangeDifficulty, CChunkBatchEnd, ChunkHeightmaps, ChunkBlockEntity,
        ChunkBiomeEntry, CChunksBiomes, CClearTitle, CCloseContainer, CCombatDeath,
        CCombatEnd, CommandSuggestion, CCommandSuggestions, ProtoNodeTypeLiteral,
        ArgumentTypeFloat, ArgumentTypeDouble, ArgumentTypeInteger, ArgumentTypeLong,
        ArgumentTypeEntity, ArgumentTypeVec3, ArgumentTypeVec2, ArgumentTypeScoreHolder,
        ArgumentTypeTime, ArgumentTypeResourceOrTag, ArgumentTypeResourceOrTagKey,
        ArgumentTypeResource, ArgumentTypeResourceKey, ArgumentTypeResourceSelector,
        ArgumentTypeLootTable, ArgumentTypeLootPredicate, ArgumentTypeLootModifier,
        ArgumentTypeContextFloatProvider, ArgumentTypeContextIntProvider,
        ArgumentTypeSlotSource, StringProtoArgBehavior, ArgumentType,
        SuggestionProviders, ProtoNodeTypeArgument, ProtoNodeType, ProtoNode, CCommands,
        CPlayCookieRequest, CCustomChatCompletions, CCustomPayload,
        CPlayCustomReportDetails, CDamageEvent, CDebugBlockValue, CDebugChunkValue,
        CDebugEntityValue, CDebugEvent, CDebugSample, CDeleteChat, CPlayDisconnect,
        CDisguisedChatMessage, CDisplayObjective, CEntityAnimation, CSwingArm, Animation,
        CSetEntityMetadata, CEntityPositionSync, CEntitySoundEffect, CEntityStatus,
        CEntityVelocity, CExplosion, CGameEvent, GameEvent, CGameRuleValues,
        CGameTestHighlightPos, CGameTestRelativePos, CHeadRot, CHurtAnimation,
        CInitializeWorldBorder, CItemCooldown, CKeepAlive, CLevelEvent, LightData,
        CChunkData, CLightUpdate, MapIcon, MapPatch, CMapItemData, MerchantOffer,
        CMerchantOffers, MinecartStep, CMoveMinecartAlongTrack, CMoveVehicle,
        CMultiBlockUpdate, COpenBook, COpenMountScreen, COpenScreen, COpenSignEditor,
        ParticleRandomization, CParticle, CPlayPing, CPingResponse, CPlaceGhostRecipe,
        CPlayerAbilities, InitChat, PreviousMessage, FilterType, CPlayerChatMessage,
        CPlayerLookAt, CPlayerPosition, CRemovePlayerInfo, CPlayerRotation,
        PlayerSpawnData, CLogin, CPlayerSpawnPosition, CPostEffects, CProjectilePower,
        CRecipeBookAdd, CRecipeBookAddFiltered, CRecipeBookRemove, CRecipeBookSettings,
        CRemoveEntities, CRemoveMobEffect, CRemoveResourcePack, CResetScore, CRespawn,
        CSelectAdvancementsTab, CServerData, CPlayServerLinks, CSetBorderCenter,
        CSetBorderLerpSize, CSetBorderSize, CSetBorderWarningDelay,
        CSetBorderWarningDistance, CSetCamera, CSetChunkCacheRadius,
        CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
        CSetEntityLink, CSetEquipment, CSetExperience, CSetHealth, CSetSelectedSlot,
        CSetPassengers, CSetPlayerInventory, TeamMethod, TeamParameters, CSetPlayerTeam,
        CSetSimulationDistance, CUpdateTime, CTitleText, CTitleAnimation,
        CPlayShowDialog, CSoundEffect, CSpawnEntity, CStopSound, CStoreCookie, CSubtitle,
        CSystemChatMessage, CTabList, CTagQueryResponse, CTakeItemEntity,
        CTeleportEntity, CTestInstanceBlockStatus, CTickingState, CTickingStep,
        CTransfer, CUnloadChunk, CUpdateAdvancements, AttributeModifier, Property,
        CLoginSuccess, PlayerActionAddPlayer, PlayerAction, Player, CPlayerInfoUpdate,
        CUpdateAttributes, CUpdateEntityPos, CUpdateEntityPosRot, CUpdateEntityRot,
        CUpdateMobEffect, CUpdateObjectives, Mode, RenderType, CUpdateRecipes,
        CUpdateScore, CUpdateTagsPlay, WaypointOperation, WaypointTargetChunk,
        WaypointTarget, WaypointIcon, TrackedWaypoint, CWaypoint, CWorldEvent,
        StatusCPingResponse, StatusCStatusResponse, ServerboundPacket, ClientboundPacket
        };
    };
    (java_packets) => {
        sdk_exports!(types java_packets);
    };
    (types player) => {
        pub use $crate::host::player:: { Workstation, MerchantOffer, PlayerWeather,
        ProjectileType, ClientGameEvent, KnownServerLink, ServerLinkLabel, ServerLink,
        PlayerAbilities, PlayerSkin, SkinParts, BedrockAbility, BedrockStatusFlag,
        JavaMinecraftVersion, BedrockMinecraftVersion, CommandFailure, ChatError,
        ChatMode, JavaPlayerSettings, BedrockDeviceOs, BedrockInputMode,
        BedrockUiProfile, BedrockGraphicsMode, BedrockPlayerSettings,
        BedrockDisconnectReason, SocketTeardownPolicy, JavaKickOptions,
        BedrockKickOptions, BanPlayerOptions, BanIpOptions, JavaResourcePack,
        BedrockResourcePackEntry, BedrockResourcePacksInfo, BedrockPlayer, JavaPlayer,
        Player };
    };
    (player) => {
        sdk_exports!(types player); pub use $crate::host::player:: { get_world_players };
    };
    (types boss_bar) => {
        pub use $crate::host::boss_bar:: { BossBarColor, BossBarDivision,
        BossBarMetadata, BossBar };
    };
    (boss_bar) => {
        sdk_exports!(types boss_bar);
    };
    (types event) => {
        pub use $crate::host::event:: { ServerboundPacket, ClientboundPacket,
        EventPriority, PlayerFishState, EntityInteractionAction, InteractAction,
        ServerListPingAddress, ServerLoadType, RawPacket, JavaConnectionState,
        TargetReason, InventoryAction, InventoryTarget, InventoryCloseReason,
        InventoryDragType, InventoryChangeCause, TeleportCause, EnchantmentOffer,
        EnchantmentValue, LoginQuery, LoginQueryAnswer, LoginIdentity, LoginDecision,
        PlayerJoinEvent, PlayerLeaveEvent, PlayerTransferEvent, PlayerLoginEvent,
        PlayerChatEvent, PlayerCommandSendEvent, PlayerPermissionCheckEvent,
        PlayerMoveEvent, PlayerTeleportEvent, TeleportDetails, PlayerChangeWorldEvent,
        PlayerRespawnEvent, PlayerExpChangeEvent, PlayerItemHeldEvent,
        PlayerChangedMainHandEvent, PlayerGamemodeChangeEvent, PlayerCustomPayloadEvent,
        PlayerFishEvent, PlayerEggThrowEvent, PlayerInteractUnknownEntityEvent,
        PlayerInteractEntityEvent, PlayerInteractEvent, PlayerToggleSneakEvent,
        PlayerToggleFlightEvent, PlayerToggleSprintEvent, InventoryClickEvent,
        InventoryClickDetails, InventoryCloseEvent, InventoryCloseDetails,
        BlockRedstoneEvent, BlockBreakEvent, BlockBurnEvent, BlockDestroyEvent,
        BlockCanBuildEvent, BlockGrowEvent, BlockPlaceEvent, BedrockFormResponseEvent,
        DialogClickActionEvent, DialogShowEvent, DialogClearEvent, ServerCommandEvent,
        ServerListPingEvent, ServerLoadEvent, SpawnChangeEvent, ServerBroadcastEvent,
        ServerTickStartEvent, ServerTickEndEvent, TabCompleteEvent, PluginEnableEvent,
        PluginDisableEvent, ServiceRegisterEvent, ServiceUnregisterEvent,
        PacketReceivedEvent, PacketSentEvent, JavaConnectionPacketReceivedEvent,
        JavaConnectionPacketSentEvent, BedrockConnectionPacketReceivedEvent,
        BedrockConnectionPacketSentEvent, ChunkLoadEvent, ChunkSaveEvent, ChunkSendEvent,
        EntityDamageEvent, EntityDeathEvent, PlayerDeathEvent, EntitySpawnEvent,
        EntityCombustEvent, EntityRegainHealthEvent, EntityAirChangeEvent,
        EntityBreedEvent, EntityDismountEvent, EntityDyeEvent, EntityEnterLoveModeEvent,
        EntityExplodeEvent, EntityMountEvent, EntityPickupItemEvent, EntityPortalEvent,
        EntityResurrectEvent, EntityShootBowEvent, EntityTameEvent, EntityTargetEvent,
        EntityTeleportEvent, EntityToggleGlideEvent, EntityTransformEvent,
        PlayerItemConsumeEvent, PlayerItemDamageEvent, PlayerDropItemEvent,
        PlayerBedEnterEvent, PlayerBedLeaveEvent, PlayerBucketEmptyEvent,
        PlayerBucketFillEvent, BlockDamageEvent, BlockIgniteEvent, BlockFromToEvent,
        BlockFormEvent, BlockFadeEvent, BlockDispenseEvent, BlockExplodeEvent,
        BlockPhysicsEvent, BlockPistonExtendEvent, BlockPistonRetractEvent,
        NotePlayEvent, SignChangeEvent, SpongeAbsorbEvent, TntPrimeEvent,
        WeatherChangeEvent, ThunderChangeEvent, WorldLoadEvent, WorldUnloadEvent,
        AsyncStructureGenerateEvent, AsyncStructureSpawnEvent, ChunkPopulateEvent,
        ChunkUnloadEvent, EntitiesLoadEvent, EntitiesUnloadEvent, GenericGameEvent,
        LootGenerateEvent, PortalCreateEvent, StructureGrowEvent, TimeSkipEvent,
        WorldInitEvent, WorldSaveEvent, InventoryOpenEvent, InventoryOpenDetails,
        InventoryDragEvent, InventoryDragDetails, CraftItemEvent, FurnaceSmeltEvent,
        BrewEvent, BrewingStandFuelEvent, FurnaceBurnEvent, FurnaceExtractEvent,
        FurnaceStartSmeltEvent, HopperInventorySearchEvent, InventoryCreativeEvent,
        InventoryInteractEvent, InventoryInteractDetails, InventoryMoveItemEvent,
        InventoryMoveItemDetails, InventoryPickupItemEvent, PrepareAnvilEvent,
        PrepareAnvilDetails, PrepareGrindstoneEvent, PrepareInventoryResultEvent,
        PrepareItemCraftEvent, PrepareItemCraftDetails, PrepareSmithingEvent,
        PrepareSmithingDetails, SmithItemEvent, TradeSelectEvent,
        VehicleBlockCollisionEvent, VehicleCollisionEvent, VehicleCreateEvent,
        VehicleDamageEvent, VehicleDestroyEvent, VehicleEnterEvent,
        VehicleEntityCollisionEvent, VehicleExitEvent, VehicleMoveEvent,
        VehicleUpdateEvent, PrepareItemEnchantEvent, EnchantItemEvent,
        MapInitializeEvent, HangingBreakEvent, HangingBreakByEntityEvent,
        HangingPlaceEvent, BellResonateEvent, BellRingEvent, BlockBrushEvent,
        BlockCookEvent, BlockDamageAbortEvent, BlockDispenseArmorEvent,
        BlockDispenseLootEvent, BlockDropItemEvent, BlockExpEvent, BlockFertilizeEvent,
        BlockMultiPlaceEvent, BlockReceiveGameEvent, BlockShearEntityEvent,
        BlockSpreadEvent, BrewingStartEvent, CampfireStartEvent,
        CauldronLevelChangeEvent, CrafterCraftEvent, CrafterCraftDetails,
        EntityBlockFormEvent, FluidLevelChangeEvent, InventoryBlockStartEvent,
        LeavesDecayEvent, MoistureChangeEvent, SculkBloomEvent, VaultDisplayItemEvent,
        CreatureSpawnEvent, EnderDragonChangePhaseEvent, EntityBreakDoorEvent,
        EntityChangeBlockEvent, EntityDamageByBlockEvent, EntityDamageByEntityEvent,
        EntityDropItemEvent, EntityEnterBlockEvent, EntityExhaustionEvent,
        EntityInteractEvent, EntityKnockbackEvent, EntityPlaceEvent,
        EntityPoseChangeEvent, EntityPotionEffectEvent, EntitySpellCastEvent,
        EntityTargetLivingEntityEvent, EntityToggleSitEvent, EntityToggleSwimEvent,
        ExplosionPrimeEvent, FireworkExplodeEvent, FoodLevelChangeEvent,
        ItemDespawnEvent, ItemMergeEvent, ItemSpawnEvent, PiglinBarterEvent,
        ProjectileHitEvent, ProjectileLaunchEvent, SheepDyeWoolEvent,
        SheepRegrowWoolEvent, SlimeSplitEvent, StriderTemperatureChangeEvent,
        VillagerAcquireTradeEvent, VillagerCareerChangeEvent,
        VillagerReplenishTradeEvent, WardenAngerChangeEvent, AreaEffectCloudApplyEvent,
        ArrowBodyCountChangeEvent, BatToggleSleepEvent, CreeperPowerEvent,
        EntityCombustByBlockEvent, EntityCombustByEntityEvent,
        EntityKnockbackByEntityEvent, EntityPortalEnterEvent, EntityPortalExitEvent,
        EntityRemoveEvent, EntityTargetBlockEvent, EntityUnleashEvent, ExpBottleEvent,
        HorseJumpEvent, LingeringPotionSplashEvent, PigZapEvent, PigZombieAngerEvent,
        PotionSplashEvent, SpawnerSpawnEvent, TrialSpawnerSpawnEvent,
        VillagerReputationChangeEvent, AsyncPlayerChatEvent, AsyncPlayerPreLoginEvent,
        PlayerAdvancementDoneEvent, PlayerAnimationEvent,
        PlayerArmorStandManipulateEvent, PlayerBucketEntityEvent,
        PlayerChangedWorldEvent, PlayerChannelEvent, PlayerCommandPreprocessEvent,
        PlayerEditBookEvent, PlayerElytraBoostEvent, PlayerExpCooldownChangeEvent,
        PlayerHarvestBlockEvent, PlayerHideEntityEvent, PlayerItemBreakEvent,
        PlayerItemMendEvent, PlayerKickEvent, PlayerLeashEntityEvent,
        PlayerLevelChangeEvent, PlayerLocaleChangeEvent, PlayerNameEntityEvent,
        PlayerOpenSignEvent, PlayerPortalEvent, PlayerPreLoginEvent, PlayerRiptideEvent,
        PlayerShearEntityEvent, PlayerShowEntityEvent, PlayerSpawnChangeEvent,
        PlayerStatisticIncrementEvent, PlayerSwapHandsEvent, PlayerTakeLecternBookEvent,
        PlayerUnleashEntityEvent, PlayerVelocityEvent, PlayerInputEvent,
        PlayerInteractAtEntityEvent, PlayerLinksSendEvent, PlayerPickupArrowEvent,
        PlayerRecipeBookClickEvent, PlayerRecipeBookSettingsChangeEvent,
        PlayerRecipeDiscoverEvent, PlayerRegisterChannelEvent,
        PlayerResourcePackStatusEvent, PlayerSpawnLocationEvent,
        PlayerUnregisterChannelEvent, RaidFinishEvent, RaidSpawnWaveEvent, RaidStopEvent,
        RaidTriggerEvent, LightningStrikeEvent, PlayerChatRenderEvent,
        PlayerChatViewerEvent, PlayerAuthenticationFailedEvent,
        InventoryContentsChangeEvent, InventoryButtonClickEvent,
        PlayerInventorySlotChangeEvent, EventType, Event };
    };
    (event) => {
        sdk_exports!(types event);
    };
    (types datapack) => {
        pub use $crate::host::datapack:: { DatapackInfo, EnablePosition, DatapackManager
        };
    };
    (datapack) => {
        sdk_exports!(types datapack);
    };
    (types recipe) => {
        pub use $crate::host::recipe:: { RecipeCategory, Ingredient,
        CustomDataIngredient, RecipeIngredient, CraftingRemainder, CraftingIngredient,
        ShapedRecipe, ShapedCraftingRecipe, ShapelessRecipe, ShapelessCraftingRecipe,
        CookingRecipe, StonecuttingRecipe, SmithingTransformRecipe, SmithingTrimRecipe,
        BrewingRecipe, TransmuteRecipe, RecipeKind, RecipeInfo, RecipeError, CookingType,
        CookingRecipeEntry, Recipe, RecipeManager };
    };
    (recipe) => {
        sdk_exports!(types recipe);
    };
    (types server) => {
        pub use $crate::host::server:: { CustomBiomeConfig, OpEntry, BannedPlayerEntry,
        BannedIpEntry, WhitelistEntry, Difficulty, Dimension, SysInfo, ServerTickInfo,
        SoundEntry, CommandSender, CommandInfo, BanManager, OpManager, Server,
        WhitelistManager };
    };
    (server) => {
        sdk_exports!(types server);
    };
    (types command) => {
        pub use $crate::host::command:: { CommandError, SuggestionRequest,
        CommandSuggestion, CommandSuggestions, EntityArgument, CommandSenderType,
        PermissionLevel, StringType, ArgumentType, SuggestionType, BossbarColor,
        BossbarStyle, SoundCategory, EntityAnchor, Number, NotInBounds, Arg,
        CommandContext, Command, CommandNode, CommandSender, ConsumedArgs };
    };
    (command) => {
        sdk_exports!(types command); pub use $crate::host::command:: {
        take_released_handlers };
    };
    (types context) => {
        pub use $crate::host::context:: { MarketplaceMetadata, Context };
    };
    (context) => {
        sdk_exports!(types context);
    };
    (types chat) => {
        pub use $crate::host::chat:: { ChatRenderer, Audience };
    };
    (chat) => {
        sdk_exports!(types chat); pub use $crate::host::chat:: { register_renderer,
        send_to_audience };
    };
    (types display) => {
        pub use $crate::host::display:: { BillboardMode, ItemDisplayMode, TextAlignment,
        Vector3f, Quaternionf, DisplayTransformation, BlockDisplayEntity, DisplayEntity,
        InteractionEntity, ItemDisplayEntity, TextDisplayEntity };
    };
    (display) => {
        sdk_exports!(types display);
    };
    (types entity) => {
        pub use $crate::host::entity:: {};
    };
    (entity) => {
        sdk_exports!(types entity);
    };
    (types i18n) => {
        pub use $crate::host::i18n:: {};
    };
    (i18n) => {
        sdk_exports!(types i18n); pub use $crate::host::i18n:: { translate,
        load_translations };
    };
    (types ipc) => {
        pub use $crate::host::ipc:: { PluginId, IpcMessage };
    };
    (ipc) => {
        sdk_exports!(types ipc); pub use $crate::host::ipc:: { send_ipc_message };
    };
    (types logging) => {
        pub use $crate::host::logging:: { Level };
    };
    (logging) => {
        sdk_exports!(types logging); pub use $crate::host::logging:: { log, log_tracing
        };
    };
    (types scheduler) => {
        pub use $crate::host::scheduler:: {};
    };
    (scheduler) => {
        sdk_exports!(types scheduler); pub use $crate::host::scheduler:: {
        schedule_delayed_task, schedule_repeating_task, cancel_task };
    };
    (types game_events) => {
        pub use $crate::host::game_events:: { GameEvent };
    };
    (game_events) => {
        sdk_exports!(types game_events);
    };
    (types potions) => {
        pub use $crate::host::potions:: { PotionType };
    };
    (potions) => {
        sdk_exports!(types potions);
    };
    (types gametest) => {
        pub use $crate::host::gametest:: { Direction, GameMode, BlockPermutation,
        SimulatedPlayer, Test, Vector2, Vector3, ItemType, DimensionType, FluidType,
        DimensionLocation, ItemTypeOrId, DimensionTypeOrId, VoidCallbackId,
        TestCallbackId, AsyncTestCallbackId, BlockPredicateCallbackId,
        EntityPredicateCallbackId, LookDuration, MoveToOptions, FenceConnectivity,
        NavigationResult, GameTestSequence, RegistrationBuilder, SculkSpreader };
    };
    (gametest) => {
        sdk_exports!(types gametest); pub use $crate::host::gametest:: { register,
        register_async, set_after_batch_callback, set_before_batch_callback,
        spawn_simulated_player };
    };
}
macro_rules! sdk_guest_bindings {
    () => {
        impl < P : Plugin > $crate::wit::Guest for Component < P > { fn init_plugin() {
        dispatch!(init_plugin()) } async fn on_load(arg0 : $crate::wit::Context) ->
        ::core::result::Result < (), String > { dispatch!(on_load(arg0)) . await } async
        fn on_unload(arg0 : $crate::wit::Context) -> ::core::result::Result < (), String
        > { dispatch!(on_unload(arg0)) . await } async fn handle_event(arg0 : u32, arg1 :
        $crate::wit::ServerInstance, arg2 : & $crate::wit::Event) {
        dispatch!(handle_event(arg0, arg1, arg2)) . await } async fn handle_command(arg0
        : u32, arg1 : $crate::wit::CommandSender, arg2 : $crate::wit::ServerInstance,
        arg3 : $crate::wit::ConsumedArgs) -> ::core::result::Result < i32,
        $crate::wit::CommandError > { dispatch!(handle_command(arg0, arg1, arg2, arg3)) .
        await } async fn handle_command_suggestion(arg0 : u32, arg1 :
        $crate::wit::CommandSender, arg2 : $crate::wit::ServerInstance, arg3 :
        $crate::wit::SuggestionRequest) -> $crate::wit::CommandSuggestions {
        dispatch!(handle_command_suggestion(arg0, arg1, arg2, arg3)) . await } async fn
        handle_task(arg0 : u32, arg1 : $crate::wit::ServerInstance) {
        dispatch!(handle_task(arg0, arg1)) . await } async fn handle_ipc_message(arg0 :
        $crate::wit::PluginId, arg1 : $crate::wit::IpcMessage) -> ::core::result::Result
        < $crate::wit::IpcMessage, String > { dispatch!(handle_ipc_message(arg0, arg1)) .
        await } async fn handle_ai_goal_can_start(arg0 : u32, arg1 :
        $crate::wit::ServerInstance, arg2 : $crate::wit::Entity) -> bool {
        dispatch!(handle_ai_goal_can_start(arg0, arg1, arg2)) . await } async fn
        handle_ai_goal_should_continue(arg0 : u32, arg1 : $crate::wit::ServerInstance,
        arg2 : $crate::wit::Entity) -> bool {
        dispatch!(handle_ai_goal_should_continue(arg0, arg1, arg2)) . await } async fn
        handle_ai_goal_start(arg0 : u32, arg1 : $crate::wit::ServerInstance, arg2 :
        $crate::wit::Entity) { dispatch!(handle_ai_goal_start(arg0, arg1, arg2)) . await
        } async fn handle_ai_goal_tick(arg0 : u32, arg1 : $crate::wit::ServerInstance,
        arg2 : $crate::wit::Entity) { dispatch!(handle_ai_goal_tick(arg0, arg1, arg2)) .
        await } async fn handle_ai_goal_stop(arg0 : u32, arg1 :
        $crate::wit::ServerInstance, arg2 : $crate::wit::Entity) {
        dispatch!(handle_ai_goal_stop(arg0, arg1, arg2)) . await } } impl < P : Plugin >
        $crate::wit::exports::pumpkin::plugin::metadata::Guest for Component < P > { fn
        get_metadata() -> $crate::wit::exports::pumpkin::plugin::metadata::PluginMetadata
        { dispatch!(metadata get_metadata()) } } impl < P : Plugin >
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::Guest for Component <
        P > { fn invoke_void(arg0 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::VoidCallbackId) {
        dispatch!(gametest_callbacks invoke_void(arg0)) } fn invoke_test(arg0 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::TestCallbackId, arg1 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::Test) {
        dispatch!(gametest_callbacks invoke_test(arg0, arg1)) } async fn
        invoke_async_test(arg0 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::AsyncTestCallbackId,
        arg1 : $crate::wit::exports::pumpkin::plugin::gametest_callbacks::Test) {
        dispatch!(gametest_callbacks invoke_async_test(arg0, arg1)) . await } fn
        invoke_block_predicate(arg0 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::BlockPredicateCallbackId,
        arg1 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::BlockPermutation) ->
        bool { dispatch!(gametest_callbacks invoke_block_predicate(arg0, arg1)) } fn
        invoke_entity_predicate(arg0 :
        $crate::wit::exports::pumpkin::plugin::gametest_callbacks::EntityPredicateCallbackId,
        arg1 : & $crate::wit::exports::pumpkin::plugin::gametest_callbacks::Entity) ->
        bool { dispatch!(gametest_callbacks invoke_entity_predicate(arg0, arg1)) } }
    };
}
