//! [`HomeScreen`]'s state and the small types it holds.
//!
//! Fields are `pub(super)` so [`data`](super::data) and [`view`](super::view) can
//! reach them but nothing outside the home screen can.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::*;
use twilight_model::id::{
    Id,
    marker::{ChannelMarker, GuildMarker, MessageMarker, RoleMarker, UserMarker},
};

use crate::discord::{self, DirectMessage, Guild};
use crate::platform::prefs;
use crate::ui::smooth_scroll::SmoothScroll;

use super::activities::{ActivitySession, ShelfState};
use super::channels::ChannelGroup;
use super::commands::{CommandChoices, IndexState, PendingCommands};
use super::components::Components;
use super::composer::{Autocomplete, EditingMessage, ReplyTarget, Typist};
use super::data::attachments::PendingAttachment;
use super::data::gif::LoadedGifs;
use super::folders::RailEntry;
use super::friends::Friends;
use super::gifs::{FavoriteGifState, GifHome};
use super::history_cache::HistoryCache;
use super::media::VideoPlayback;
use super::member_list_cache::MemberListCache;
use super::navigation::Navigation;
use super::popups::{
    EmojiPicker, GifPicker, ImageViewer, PinsPopup, ProfileModal, ProfilePopup, Reactors,
    StickerPicker, ThreadsPopup,
};
use super::quick_switcher::Frecency;
use super::search::{SearchNames, SearchPanel, SearchSuggestions};
use super::selection::{Selection, TextCopies, TextRegions};
use super::threads::{ThreadDraft, Threads};
use super::unread::Unreads;
use super::voice::{PendingVoice, ScreenShare, StreamWatch, VoiceCall, VoiceSettings};
use crate::voice::VoiceEngine;
use crate::voice::stream::StreamEvent;

const COMPOSER_MAX_ROWS: usize = 12;

/// Messages from either loaded end at which the next page is fetched; it takes
/// a round trip, and a scroll reaching the end first would stall.
const PAGE_PREFETCH: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Guild,
    DirectMessages,
}

pub(super) type MemberRoles = HashMap<Id<UserMarker>, Vec<Id<RoleMarker>>>;

pub(super) struct MemberList {
    pub guild_id: Id<GuildMarker>,
    pub channel_id: Id<ChannelMarker>,
    /// Kept across a channel switch within the guild: channels the same people
    /// see share a list and Discord carries on with it.
    pub id: Option<String>,
    pub groups: Vec<discord::MemberListGroup>,
    /// Headers included, at Discord's indices; `None` for unsynced rows (placeholders).
    pub rows: Vec<Option<discord::MemberListItem>>,
    pub ranges: Vec<[usize; 2]>,
    pub scroll: UniformListScrollHandle,
}

#[derive(Default)]
pub(super) struct DmList {
    pub list: Vec<DirectMessage>,
    pub loading: bool,
    pub error: Option<String>,
    pub loaded: bool,
    /// Refetch after a message arrived in a conversation the list lacks.
    pub refreshing: bool,
    /// Each DM override's flags; `CHANNEL_FAVORITED` among them pins the conversation.
    pub override_flags: HashMap<Id<ChannelMarker>, u64>,
}

/// What's known of each guild beyond the guild itself, by guild id.
#[derive(Default)]
pub(super) struct GuildData {
    /// From `READY`, or a fetch where it hasn't arrived. Opening a guild draws
    /// from here at once.
    pub channels: HashMap<Id<GuildMarker>, Vec<discord::Channel>>,
    /// Changed since sent; opening one draws what's there and refetches underneath.
    pub stale_channels: HashSet<Id<GuildMarker>>,
    pub fetching_channels: HashSet<Id<GuildMarker>>,
    pub roles: HashMap<Id<GuildMarker>, HashMap<Id<RoleMarker>, discord::Role>>,
    /// A guild missing here allows only the default.
    pub upload_limits: HashMap<Id<GuildMarker>, u64>,
    pub emojis: HashMap<Id<GuildMarker>, Vec<discord::GuildEmoji>>,
    pub stickers: HashMap<Id<GuildMarker>, Vec<discord::Sticker>>,
    pub appearances: HashMap<Id<GuildMarker>, discord::GuildAppearance>,
    pub owners: HashMap<Id<GuildMarker>, Id<UserMarker>>,
    /// The signed-in user's decide whether a role mention pings them.
    pub member_roles: HashMap<Id<GuildMarker>, MemberRoles>,
    pub members: HashMap<Id<GuildMarker>, HashMap<Id<UserMarker>, discord::GuildMember>>,
    /// Stops an author who left the guild, or a webhook, being re-requested with
    /// every page.
    pub requested_members: HashSet<(Id<GuildMarker>, Id<UserMarker>)>,
    /// By guild and lowercased query, so retyping doesn't ask again.
    pub member_searches: HashSet<(Id<GuildMarker>, String)>,
}

/// Discord's own sticker packs, fetched the first time the picker opens.
#[derive(Default)]
pub(super) struct StickerPacks {
    pub packs: Vec<discord::StickerPack>,
    pub loading: bool,
    /// Cleared by the next opening, which tries again.
    pub error: Option<String>,
}

/// A view of its own so the window can replay it from the last frame instead
/// of rebuilding every visible message when the typing dots animate.
pub(super) struct MessageListView {
    pub(super) screen: WeakEntity<HomeScreen>,
}

/// A view of its own, since an animation redraws its view every frame.
pub(super) struct TypingDots;

pub struct HomeScreen {
    pub(super) view: View,
    pub(super) guilds: Vec<Guild>,
    /// `None` until `GET /users/@me` resolves (or if it fails).
    pub(super) current_user: Option<discord::CurrentUser>,
    pub(super) rail_entries: Vec<RailEntry>,
    /// `None` until the settings-proto fetch resolves; the rail uses plain guild order.
    pub(super) guild_folders: Option<discord::GuildFolders>,
    /// From settings-proto. Until it resolves the panel shows online and
    /// nothing is sent to the gateway.
    pub(super) presence_status: Option<discord::PresenceStatus>,
    /// Anyone missing is shown offline: Discord sends presences only for friends
    /// and shared-guild users, and never offline ones up front.
    pub(super) user_presences: HashMap<Id<UserMarker>, discord::PresenceStatus>,
    /// What they're doing, for the full profile; only users doing something.
    pub(super) user_activities: HashMap<Id<UserMarker>, Vec<discord::Activity>>,
    /// By folder id; folders start collapsed.
    pub(super) expanded_folders: HashSet<i64>,
    pub(super) selected_guild: Option<Id<GuildMarker>>,
    pub(super) loading: bool,
    pub(super) error: Option<String>,
    /// Set through `set_channel_groups`, which keeps `channel_index` in step.
    pub(super) channel_groups: Vec<ChannelGroup>,
    /// (group, channel) indices; channels are looked up by id for every message drawn.
    pub(super) channel_index: HashMap<Id<ChannelMarker>, (usize, usize)>,
    pub(super) last_guild_channel: HashMap<Id<GuildMarker>, Id<ChannelMarker>>,
    pub(super) last_dm: Option<Id<ChannelMarker>>,
    /// The mouse's back and forward buttons step through this.
    pub(super) navigation: Navigation,
    pub(super) selected_channel: Option<Id<ChannelMarker>>,
    /// A selected DM reuses `selected_channel` and the message plumbing.
    pub(super) dms: DmList,
    pub(super) collapsed_categories: HashSet<Id<ChannelMarker>>,
    pub(super) unreads: Unreads,
    /// Ranks the quick switcher; see [`Frecency`].
    pub(super) frecency: Frecency,
    /// Last message read when the conversation opened; the "new" divider sits under it.
    pub(super) unread_marker: Option<Id<MessageMarker>>,
    /// Suppresses acking until the conversation is left.
    pub(super) marked_unread: bool,
    /// Debounced acks by channel, and the timer that sends them.
    pub(super) pending_acks: HashMap<Id<ChannelMarker>, Id<MessageMarker>>,
    pub(super) ack_flush: Option<Task<()>>,
    pub(super) channels_loading: bool,
    pub(super) channels_error: Option<String>,
    pub(super) messages: Vec<discord::Message>,
    /// Set once `messages` arrive; this is what's cached on leaving.
    pub(super) messages_channel: Option<Id<ChannelMarker>>,
    pub(super) history_cache: HistoryCache,
    pub(super) messages_loading: bool,
    pub(super) messages_error: Option<String>,
    pub(super) older_loading: bool,
    pub(super) reached_oldest: bool,
    /// Scrolling down through history opened further back than the present.
    pub(super) newer_loading: bool,
    /// False only when the conversation opened at an unread run longer than a
    /// page, until paging forward or jumping to the present.
    pub(super) reached_newest: bool,
    /// Decides whether a live message snaps the list down or is appended silently.
    pub(super) at_bottom: bool,
    /// Bumped on wholesale replacement so a page fetched for the old messages can't land.
    pub(super) messages_generation: u64,
    /// A link's target, applied once its channel's conversation loads.
    pub(super) pending_jump: Option<(Id<ChannelMarker>, Id<MessageMarker>)>,
    /// Highlighted briefly after a jump, and the timer that clears it.
    pub(super) flashed_message: Option<Id<MessageMarker>>,
    pub(super) flash_timer: Option<Task<()>>,
    pub(super) send_error: Option<String>,
    pub(super) replying_to: Option<ReplyTarget>,
    /// At most one, like Discord.
    pub(super) editing: Option<EditingMessage>,
    pub(super) pending_attachments: Vec<PendingAttachment>,
    /// Stable keys for `pending_attachments`, even if the same image is pasted twice.
    pub(super) next_attachment_id: u64,
    pub(super) voice: Option<VoiceCall>,
    pub(super) voice_settings: VoiceSettings,
    /// Source of every participant list: call stage tiles and sidebar names.
    pub(super) voice_states: HashMap<Id<UserMarker>, discord::VoiceUserState>,
    /// From received audio, not the gateway.
    pub(super) voice_speaking: HashSet<Id<UserMarker>>,
    /// Only calls the gateway has reported; nobody being rung is an empty list.
    pub(super) call_ringing: HashMap<Id<ChannelMarker>, Vec<Id<UserMarker>>>,
    pub(super) pending_voice: Option<PendingVoice>,
    pub(super) voice_engine: Option<VoiceEngine>,
    /// Present from the moment it's announced to the gateway.
    pub(super) screen_share: Option<ScreenShare>,
    /// One channel for all streams, each event tagged with its stream.
    pub(super) stream_events: Option<futures::channel::mpsc::UnboundedSender<StreamEvent>>,
    /// Present from the moment it's requested.
    pub(super) watching: Option<StreamWatch>,
    /// Returned to gpui's sprite atlas on the next render, the one place a window
    /// is always at hand whatever ended the watch.
    pub(super) retired_stream_frames: Vec<Arc<RenderImage>>,
    /// Tiles are sized to fill this area before they're built, so a change is
    /// caught at paint and the stage laid out again.
    pub(super) voice_stage_size: Size<Pixels>,
    /// While open, the voice channel is the conversation every message path
    /// works on. Kept across voice channels until closed.
    pub(super) voice_chat_open: bool,
    /// By the channel they run in; kept for every guild, as `READY` sends them all.
    pub(super) activity_instances: HashMap<Id<ChannelMarker>, Vec<discord::ActivityInstance>>,
    /// By guild, `None` for calls outside one. Fetched when a call opens.
    pub(super) activity_shelf: HashMap<Option<Id<GuildMarker>>, ShelfState>,
    pub(super) activity: Option<ActivitySession>,
    pub(super) next_activity_session: u64,
    /// Why the last launch failed, shown in the activities menu until the next.
    pub(super) activity_error: Option<String>,
    /// Voice join and leave are gateway commands, not REST calls.
    pub(super) gateway: Option<discord::GatewaySender>,
    /// From whichever of `READY` or `GET /users/@me` lands first; voice needs it to identify.
    pub(super) self_user_id: Option<Id<UserMarker>>,
    /// Friends, requests and blocks; blocked users' messages raise no notification.
    pub(super) friends: Friends,
    /// Started with the gateway, whose messages it announces.
    pub(super) notifier: Option<crate::platform::notify::Notifier>,
    /// Expands the message toolbar's hidden actions inline, as in Discord.
    pub(super) shift_held: bool,
    /// Tracked apart because the toolbar overhangs the row above: moving onto it
    /// leaves its own row, which mustn't remove the toolbar.
    pub(super) hovered_message: Option<Id<MessageMarker>>,
    pub(super) hovered_toolbar: Option<Id<MessageMarker>>,
    /// Keeps the message lit while the pointer is on the menu.
    pub(super) message_menu: Option<Id<MessageMarker>>,
    /// Key and modifier events only travel the focus path, so without this the
    /// root's listeners never run.
    pub(super) focus_handle: FocusHandle,
    pub(super) profile_popup: Option<ProfilePopup>,
    pub(super) profile_modal: Option<ProfileModal>,
    /// Game details for profile widgets, by application id.
    pub(super) games: HashMap<u64, discord::GameInfo>,
    /// Asked for already, so a profile reopened mid-request doesn't ask again.
    pub(super) requested_games: HashSet<u64>,
    pub(super) profile_cache: HashMap<Id<UserMarker>, discord::UserProfile>,
    pub(super) guild_data: GuildData,
    /// Dropped when its reaction changes, then refetched by whatever still shows it.
    pub(super) reactors: HashMap<(Id<MessageMarker>, discord::ReactionEmoji), Reactors>,
    pub(super) emoji_picker: Option<EmojiPicker>,
    pub(super) sticker_picker: Option<StickerPicker>,
    pub(super) gif_picker: Option<GifPicker>,
    pub(super) gif_home: GifHome,
    pub(super) favorite_gifs: FavoriteGifState,
    pub(super) sticker_packs: StickerPacks,
    pub(super) pins_popup: Option<PinsPopup>,
    pub(super) threads: Threads,
    pub(super) threads_popup: Option<ThreadsPopup>,
    /// Open in place of the member list, like the search results.
    pub(super) thread_draft: Option<ThreadDraft>,
    pub(super) image_viewer: Option<ImageViewer>,
    pub(super) member_list: Option<MemberList>,
    pub(super) member_list_cache: MemberListCache,
    /// Persisted in prefs.
    pub(super) member_list_hidden: bool,
    /// The channel/DM sidebar's dragged width, persisted in prefs.
    pub(super) sidebar_width: Pixels,
    /// The message search box in the conversation header.
    pub(super) search_input: Entity<InputState>,
    /// Tracked from the input's events: the suggestions show only while it has focus.
    pub(super) search_focused: bool,
    pub(super) search_suggestions: Option<SearchSuggestions>,
    pub(super) search_names: SearchNames,
    /// Open in place of the member list.
    pub(super) search: Option<SearchPanel>,
    pub(super) _search_changed: Subscription,
    /// The results footer's page number, typed over to jump to a page.
    pub(super) search_page_input: Entity<InputState>,
    /// While set, the page box keeps what's typed instead of showing the page.
    pub(super) search_page_editing: bool,
    pub(super) _search_page_changed: Subscription,
    /// Cleared with the conversation, as Discord re-hides them on leaving.
    pub(super) revealed_spoilers: HashSet<SharedString>,
    pub(super) text_selection: Option<Selection>,
    pub(super) text_regions: TextRegions,
    /// In a cell because drawing only borrows the screen.
    pub(super) text_copies: RefCell<TextCopies>,
    pub(super) message_input: Entity<TextareaState>,
    pub(super) typing_sent: Option<(Id<ChannelMarker>, Instant)>,
    pub(super) typists: HashMap<Id<ChannelMarker>, Vec<Typist>>,
    pub(super) autocomplete: Option<Autocomplete>,
    /// Start of the word dismissed with escape, so typing on doesn't reopen suggestions.
    pub(super) autocomplete_dismissed: Option<usize>,
    /// (shown text, sent markup).
    pub(super) composer_mentions: Vec<(String, String)>,
    pub(super) _composer_changed: Subscription,
    /// From `READY`; commands run under it so their ephemeral replies come here.
    pub(super) gateway_session: Option<String>,
    pub(super) command_indexes: HashMap<discord::CommandIndexScope, IndexState>,
    /// By the id of the message standing in for the app's reply.
    pub(super) pending_commands: PendingCommands,
    pub(super) command_choices: CommandChoices,
    pub(super) components: Components,
    /// Answers ticked on a poll but not yet voted, by message.
    pub(super) poll_picks: HashMap<Id<MessageMarker>, Vec<u8>>,
    /// Polls showing their tally before the user has voted.
    pub(super) poll_results_shown: HashSet<Id<MessageMarker>>,
    /// Refocuses the screen when a menu or edit box closes so typing reaches the composer.
    pub(super) _focus_lost: Subscription,
    /// The taskbar thumbnail's call buttons, and what keeps them current.
    #[cfg(windows)]
    pub(super) thumb_bar: Option<(crate::platform::taskbar::ThumbBar, Subscription)>,
    pub(super) messages_list: ListState,
    pub(super) message_list_view: Entity<MessageListView>,
    pub(super) typing_dots: Entity<TypingDots>,
    pub(super) video: Option<VideoPlayback>,
    /// Cleared on channel switch so image memory doesn't grow without bound.
    pub(super) image_cache: Entity<RetainAllImageCache>,
    /// Released alongside `image_cache`.
    pub(super) gifs: LoadedGifs,
    // Wheel easing; see [`crate::ui::smooth_scroll`].
    pub(super) rail_scroll: SmoothScroll,
    pub(super) sidebar_scroll: SmoothScroll,
    pub(super) dm_scroll: SmoothScroll,
    pub(super) messages_scroll: SmoothScroll,
}

impl HomeScreen {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Enter is rebound to send (see `SendMessage`) because the input's
        // `PressEnter` event also fires for newlines.
        let message_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, COMPOSER_MAX_ROWS)
                .placeholder("Send a message")
        });

        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));

        let search_changed =
            cx.subscribe(
                &search_input,
                |this, _, event: &InputEvent, cx| match event {
                    InputEvent::Change => this.refresh_search_suggestions(cx),
                    InputEvent::Focus => this.on_search_focus(true, cx),
                    InputEvent::Blur => this.on_search_focus(false, cx),
                    InputEvent::PressEnter { .. } => {}
                },
            );

        // Digits only; the page count bounds it when submitted.
        let search_page_input = cx.new(|cx| {
            InputState::new(window, cx).validate(|text, _| text.chars().all(|c| c.is_ascii_digit()))
        });
        let search_page_changed = cx.subscribe_in(
            &search_page_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_search_page(window, cx),
                InputEvent::Focus => this.search_page_editing = true,
                InputEvent::Blur => {
                    this.search_page_editing = false;
                    cx.notify();
                }
                InputEvent::Change => {}
            },
        );

        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            this.focus_handle.focus(window, cx);
        });

        let composer_changed = cx.subscribe(&message_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.on_composer_changed(cx);
                this.refresh_autocomplete(cx);
            }
        });

        // Bottom-aligned, so splicing older items in at the front keeps the scroll position.
        let messages_list = ListState::new(0, ListAlignment::Bottom, px(512.));
        let weak = cx.entity().downgrade();
        messages_list.set_scroll_handler(move |event, _window, cx| {
            // `at_bottom` is read off the list each frame (`sync_at_bottom`):
            // the range here predates this event's scroll.
            let _ = weak.update(cx, |this, cx| {
                if event.visible_range.start <= PAGE_PREFETCH {
                    this.load_older_messages(cx);
                }
                if event.visible_range.end + PAGE_PREFETCH >= event.count {
                    this.load_newer_messages(cx);
                }
            });
        });

        let screen = cx.entity();
        let message_list_view = cx.new(|cx| {
            cx.observe(&screen, |_, _, cx| cx.notify()).detach();
            MessageListView {
                screen: screen.downgrade(),
            }
        });
        let typing_dots = cx.new(|_| TypingDots);

        let prefs = prefs::load();
        let mut this = Self {
            view: View::DirectMessages,
            guilds: Vec::new(),
            rail_entries: Vec::new(),
            guild_folders: None,
            presence_status: None,
            user_presences: HashMap::new(),
            user_activities: HashMap::new(),
            expanded_folders: HashSet::new(),
            current_user: None,
            selected_guild: None,
            loading: true,
            error: None,
            channel_groups: Vec::new(),
            channel_index: HashMap::new(),
            last_guild_channel: prefs
                .last_guild_channel
                .iter()
                .filter_map(|(&guild, &channel)| {
                    Some((Id::new_checked(guild)?, Id::new_checked(channel)?))
                })
                .collect(),
            last_dm: None,
            navigation: Navigation::default(),
            selected_channel: None,
            dms: DmList::default(),
            collapsed_categories: HashSet::new(),
            unreads: Unreads::default(),
            frecency: Frecency::default(),
            unread_marker: None,
            marked_unread: false,
            pending_acks: HashMap::new(),
            ack_flush: None,
            channels_loading: false,
            channels_error: None,
            messages: Vec::new(),
            messages_channel: None,
            history_cache: HistoryCache::default(),
            messages_loading: false,
            messages_error: None,
            older_loading: false,
            reached_oldest: false,
            newer_loading: false,
            reached_newest: true,
            at_bottom: true,
            messages_generation: 0,
            pending_jump: None,
            flashed_message: None,
            flash_timer: None,
            send_error: None,
            replying_to: None,
            editing: None,
            pending_attachments: Vec::new(),
            next_attachment_id: 0,
            voice: None,
            voice_settings: VoiceSettings {
                muted: false,
                deafened: false,
                mute_before_deafen: false,
                input_device: prefs.input_device,
                output_device: prefs.output_device,
            },
            voice_states: HashMap::new(),
            voice_speaking: HashSet::new(),
            call_ringing: HashMap::new(),
            pending_voice: None,
            voice_engine: None,
            screen_share: None,
            stream_events: None,
            watching: None,
            retired_stream_frames: Vec::new(),
            voice_stage_size: Size::default(),
            voice_chat_open: false,
            activity_instances: HashMap::new(),
            activity_shelf: HashMap::new(),
            activity: None,
            next_activity_session: 0,
            activity_error: None,
            gateway: None,
            self_user_id: None,
            friends: Friends::new(window, cx),
            notifier: None,
            shift_held: false,
            hovered_message: None,
            hovered_toolbar: None,
            message_menu: None,
            focus_handle: cx.focus_handle(),
            profile_popup: None,
            profile_modal: None,
            games: HashMap::new(),
            requested_games: HashSet::new(),
            profile_cache: HashMap::new(),
            guild_data: GuildData::default(),
            reactors: HashMap::new(),
            emoji_picker: None,
            sticker_picker: None,
            gif_picker: None,
            gif_home: GifHome::default(),
            favorite_gifs: FavoriteGifState::default(),
            sticker_packs: StickerPacks::default(),
            pins_popup: None,
            threads: Threads::default(),
            threads_popup: None,
            thread_draft: None,
            image_viewer: None,
            member_list: None,
            member_list_cache: MemberListCache::default(),
            member_list_hidden: prefs.member_list_hidden,
            sidebar_width: super::view::sidebar_width(prefs.sidebar_width),
            search_input,
            search_focused: false,
            search_suggestions: None,
            search_names: SearchNames::default(),
            search: None,
            _search_changed: search_changed,
            search_page_input,
            search_page_editing: false,
            _search_page_changed: search_page_changed,
            revealed_spoilers: HashSet::new(),
            text_selection: None,
            text_regions: TextRegions::default(),
            text_copies: RefCell::default(),
            video: None,
            message_input,
            typing_sent: None,
            typists: HashMap::new(),
            autocomplete: None,
            autocomplete_dismissed: None,
            composer_mentions: Vec::new(),
            _composer_changed: composer_changed,
            gateway_session: None,
            command_indexes: HashMap::new(),
            pending_commands: HashMap::new(),
            command_choices: CommandChoices::default(),
            components: Components::default(),
            poll_picks: HashMap::new(),
            poll_results_shown: HashSet::new(),
            _focus_lost: focus_lost,
            #[cfg(windows)]
            thumb_bar: None,
            messages_scroll: SmoothScroll::list(messages_list.clone()),
            messages_list,
            message_list_view,
            typing_dots,
            image_cache: RetainAllImageCache::new(cx),
            gifs: LoadedGifs::default(),
            rail_scroll: SmoothScroll::div(),
            sidebar_scroll: SmoothScroll::div(),
            dm_scroll: SmoothScroll::div(),
        };
        this.load_guilds(cx);
        this.load_user_settings(cx);
        this.load_frecency(cx);
        this.load_current_user(cx);
        this.load_dms(cx);
        this.start_gateway(window, cx);
        #[cfg(windows)]
        this.install_thumb_bar(window, cx);
        // Seeds the focus path so key listeners work before anything is clicked.
        this.focus_handle.focus(window, cx);
        this
    }
}
