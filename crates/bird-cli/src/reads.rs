//! Typed access to the read-only client. The plan owns all limits, targets,
//! empty states and output choices. The original parsed variant fixes which
//! network operation is permitted. Session checks can replay the same read.
use super::*;

#[derive(Debug, Default, Deserialize, PartialEq)]
pub(super) struct Route {
    pub plan: ReadPlan,
    pub target: String,
    pub empty: String,
    pub json: bool,
    pub following: bool,
    pub lookup: bool,
    pub deferred: String,
    pub warnings: Vec<String>,
    pub related: Option<usize>,
}

pub(super) fn execute(ctx: &CliContext, global: &GlobalOptions, cmd: Commands) -> CliResult<()> {
    use Commands::*;
    let mut input = Vec::with_capacity(256);
    serde_json::to_writer(&mut input, &cmd).map_err(anyhow::Error::from)?;
    let route = command(&input)?;
    let plan = &route.plan;
    if !plan.issue.is_empty() {
        return Err(CliError::usage(plan.issue.clone()));
    }
    for warning in &route.warnings {
        eprintln!("{warning}");
    }
    let target = &route.target;
    let json = route.json;
    let empty = &route.empty;
    let n = plan.limit;
    let pages = plan.pages;
    let paged = plan.paged;
    match cmd {
        Following {
            user_id, cursor, ..
        }
        | Followers {
            user_id, cursor, ..
        } => {
            let (_, rows) = ctx.read(global, |client| {
                let id = match &user_id {
                    Some(id) => id.clone(),
                    None => client.get_current_user()?.id,
                };
                Ok(if route.following {
                    client.get_following(&id, n, cursor.clone(), pages)?
                } else {
                    client.get_followers(&id, n, cursor.clone(), pages)?
                })
            })?;
            return print_users_result(&rows, json, paged);
        }
        About { .. } => {
            let (_, profile) = ctx.read(global, |c| Ok(c.get_user_about_account(target)?))?;
            if json {
                println!("{}", to_pretty_json(&profile)?);
            } else {
                display_panel(about_profile_text(&profile, target))?;
            }
        }
        Lists { .. } => {
            let (_, lists) = ctx.read(global, |c| Ok(c.get_owned_lists(n)?))?;
            if json {
                println!("{}", to_pretty_json(&lists)?);
            } else if lists.is_empty() {
                println!("{empty}");
            } else {
                display_panel(lists_text(&lists))?;
            }
        }
        News {
            json_full,
            with_tweets,
            tweets_per_item,
            ai_only,
            ..
        } => {
            let (_, items) = ctx.read(global, |c| {
                Ok(c.get_news(
                    n,
                    json_full,
                    with_tweets,
                    tweets_per_item,
                    ai_only,
                    (!plan.tabs.is_empty()).then(|| plan.tabs.clone()),
                )?)
            })?;
            return print_news_items(&items, json, route.related);
        }
        Home { json_full, .. } => {
            let (_, rows) = ctx.read(global, |c| {
                Ok(if route.following {
                    c.get_home_latest_timeline(n, json_full)?
                } else {
                    c.get_home_timeline(n, json_full)?
                })
            })?;
            print_tweets(&rows, json, empty, true);
        }
        Read { json_full, .. } => {
            let (_, row) = ctx.read(global, |c| Ok(c.get_tweet(target, json_full)?))?;
            if json {
                println!("{}", to_pretty_json(&row)?);
            } else {
                print_tweets(std::slice::from_ref(&row), false, empty, false);
                println!("{}", format_stats_line(&row));
            }
        }
        Mentions { json_full, .. } => {
            let (_, rows) = ctx.read(global, |c| {
                if !route.deferred.is_empty() {
                    return Err(CliError::usage(route.deferred.clone()));
                }
                let query = if route.lookup {
                    format!("@{}", c.get_current_user()?.username)
                } else {
                    target.clone()
                };
                Ok(c.search(&query, n, json_full, None, None)?)
            })?;
            print_tweets(&rows.tweets, json, empty, true);
        }
        _ => {
            let (client, mut page) = ctx.read(global, |c| fetch_page(c, &cmd, &route))?;
            if let Bookmarks {
                json_full,
                expand_root_only,
                author_chain,
                author_only,
                full_chain_only,
                include_ancestor_branches,
                include_parent,
                thread_meta,
                sort_chronological,
                ..
            } = cmd
            {
                page = expand_page(
                    &client,
                    page,
                    BookmarkArgs {
                        expand_root_only,
                        author_chain,
                        author_only,
                        full_chain_only,
                        include_ancestor_branches,
                        include_parent,
                        thread_meta,
                        sort_chronological,
                    },
                    json_full,
                )?;
            }
            print_tweets_result(&page, json, paged, empty);
        }
    }
    Ok(())
}

fn fetch_page(
    c: &TwitterClient,
    cmd: &Commands,
    route: &Route,
) -> CliResult<bird_core::TweetsPage> {
    use Commands::*;
    let n = route.plan.limit;
    let pages = route.plan.pages;
    let id = &route.target;
    Ok(match cmd {
        Likes {
            json_full, cursor, ..
        } => c.get_likes(n, *json_full, cursor.clone(), pages)?,
        Search {
            query,
            json_full,
            cursor,
            ..
        } => c.search(query, n, *json_full, cursor.clone(), pages)?,
        Bookmarks {
            json_full, cursor, ..
        } if id.is_empty() => c.get_bookmarks(n, *json_full, cursor.clone(), pages)?,
        Bookmarks {
            json_full, cursor, ..
        } => c.get_bookmark_folder_timeline(id, n, *json_full, cursor.clone(), pages)?,
        ListTimeline {
            json_full, cursor, ..
        } => c.get_list_timeline(id, n, *json_full, cursor.clone(), pages)?,
        Replies {
            json_full,
            cursor,
            delay,
            ..
        } => c.get_replies(
            id,
            *json_full,
            cursor.clone(),
            pages,
            Duration::from_millis(*delay),
        )?,
        Thread {
            json_full,
            cursor,
            delay,
            ..
        } => c.get_thread(
            id,
            *json_full,
            cursor.clone(),
            pages,
            Duration::from_millis(*delay),
        )?,
        UserTweets {
            json_full,
            cursor,
            delay,
            ..
        } => {
            let (uid, _, _) = c.get_user_id_by_username(id)?;
            c.get_user_tweets(
                &uid,
                n,
                *json_full,
                cursor.clone(),
                pages,
                Duration::from_millis(*delay),
            )?
        }
        _ => return Err(CliError::runtime("Unexpected read command")),
    })
}
