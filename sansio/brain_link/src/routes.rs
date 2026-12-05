//! Which channels a route means, validated once.

use std::fmt;

/// The channels one route speaks on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteChannels {
    /// Where utterances and interruptions are published.
    pub utterances: String,
    /// Where the brain's replies arrive; one of the two channels the route
    /// holds.
    pub replies: String,
    /// Where wake nudges are published; `None` publishes none.
    pub wake: Option<String>,
    /// Where the contract document is published; `None` publishes none.
    pub contract: Option<String>,
    /// Where announcements arrive, speech the brain sends that answers no
    /// turn; the other channel the route holds. `None` subscribes none.
    pub announcements: Option<String>,
}

/// Which of a route's inbound channels a channel is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inbound {
    Replies,
    Announcements,
}

impl RouteChannels {
    /// Every channel the route names, each with its field's name.
    fn named(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            Some(("utterances", self.utterances.as_str())),
            Some(("replies", self.replies.as_str())),
            self.wake.as_deref().map(|channel| ("wake", channel)),
            self.contract
                .as_deref()
                .map(|channel| ("contract", channel)),
            self.announcements
                .as_deref()
                .map(|channel| ("announcements", channel)),
        ]
        .into_iter()
        .flatten()
    }
}

/// A validated table from a route's name to its channels: at least one
/// route, every name non-empty and distinct, every channel of a shape an
/// attachment carries, and no channel named twice anywhere in the table, so a
/// delivery's channel says which route it belongs to. Channel names have no
/// defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routes {
    routes: Vec<(String, RouteChannels)>,
}

impl Routes {
    /// The table, or the first rule it breaks.
    pub fn new(routes: Vec<(String, RouteChannels)>) -> Result<Self, InvalidRoutes> {
        if routes.is_empty() {
            return Err(InvalidRoutes::NoRoute);
        }
        let mut seen: Vec<(&str, &'static str, &str)> = Vec::new();
        for (index, (name, channels)) in routes.iter().enumerate() {
            if name.is_empty() {
                return Err(InvalidRoutes::EmptyName);
            }
            if routes[..index].iter().any(|(earlier, _)| earlier == name) {
                return Err(InvalidRoutes::NamedTwice {
                    route: name.clone(),
                });
            }
            for (field, channel) in channels.named() {
                bus::check_channel(channel).map_err(|detail| InvalidRoutes::Channel {
                    route: name.clone(),
                    field,
                    detail,
                })?;
                if let Some(&(first_route, first_field, _)) =
                    seen.iter().find(|(_, _, earlier)| *earlier == channel)
                {
                    return Err(InvalidRoutes::ChannelTwice {
                        channel: channel.to_owned(),
                        first_route: first_route.to_owned(),
                        first_field,
                        second_route: name.clone(),
                        second_field: field,
                    });
                }
                seen.push((name, field, channel));
            }
        }
        Ok(Self { routes })
    }

    /// The routes, in the order they were given.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &RouteChannels)> {
        self.routes
            .iter()
            .map(|(name, channels)| (name.as_str(), channels))
    }

    pub(crate) fn index_of(&self, route: &str) -> Option<usize> {
        self.routes.iter().position(|(name, _)| name == route)
    }

    pub(crate) fn name(&self, index: usize) -> &str {
        &self.routes[index].0
    }

    pub(crate) fn channels(&self, index: usize) -> &RouteChannels {
        &self.routes[index].1
    }

    /// The route one of whose inbound channels is `channel`, and which of
    /// them it is.
    pub(crate) fn by_inbound(&self, channel: &str) -> Option<(usize, Inbound)> {
        self.routes
            .iter()
            .enumerate()
            .find_map(|(index, (_, channels))| {
                if channels.replies == channel {
                    Some((index, Inbound::Replies))
                } else if channels.announcements.as_deref() == Some(channel) {
                    Some((index, Inbound::Announcements))
                } else {
                    None
                }
            })
    }

    /// A route's inbound channel.
    pub(crate) fn inbound(&self, index: usize, kind: Inbound) -> &str {
        let channels = self.channels(index);
        match kind {
            Inbound::Replies => &channels.replies,
            Inbound::Announcements => channels
                .announcements
                .as_deref()
                .expect("a hold exists only for a channel its route names"),
        }
    }
}

/// Why a routes table was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidRoutes {
    /// The table holds no route.
    NoRoute,
    /// A route's name is empty.
    EmptyName,
    /// Two routes share a name.
    NamedTwice { route: String },
    /// A channel is not of a shape an attachment carries; `detail` is
    /// [`bus::check_channel`]'s refusal.
    Channel {
        route: String,
        field: &'static str,
        detail: String,
    },
    /// One channel is named in two places, each a route and its field, the
    /// first in table order ahead of the second.
    ChannelTwice {
        channel: String,
        first_route: String,
        first_field: &'static str,
        second_route: String,
        second_field: &'static str,
    },
}

impl fmt::Display for InvalidRoutes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidRoutes::NoRoute => f.write_str("no route is configured"),
            InvalidRoutes::EmptyName => f.write_str("a route has an empty name"),
            InvalidRoutes::NamedTwice { route } => write!(f, "route {route:?} is named twice"),
            InvalidRoutes::Channel {
                route,
                field,
                detail,
            } => write!(f, "route {route:?}, {field}: {detail}"),
            InvalidRoutes::ChannelTwice {
                channel,
                first_route,
                first_field,
                second_route,
                second_field,
            } => write!(
                f,
                "channel {channel:?} is named by route {first_route:?}, {first_field} and by \
                 route {second_route:?}, {second_field}: each channel carries one kind of \
                 message and must be distinct"
            ),
        }
    }
}

impl std::error::Error for InvalidRoutes {}
