//! Finds out whether the internet knows this computer's public name.
//!
//! Tailscale's own resolver answers on this computer before others can see the name. And a public
//! server that is asked too early repeats for minutes that there is no such name. So N4TSULINK
//! asks the name servers of Tailscale's domain, which know a new name at once.

use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};

use anyhow::{Context as _, Result, bail, ensure};
use reqwest::header;
use serde_json::Value;
use tokio::{
    net::{UdpSocket, lookup_host},
    time::timeout,
};

use crate::link::client;

/// Returns no servers if this network hides them.
pub async fn servers(host: &str) -> Vec<SocketAddr> {
    let find = async {
        let dots = host.rmatch_indices('.').nth(1);
        let domain = &host[dots.map_or(0, |(dot, _)| dot + 1)..];
        let mut servers = Vec::new();
        for name in public_lookup(domain, "NS").await.unwrap_or_default() {
            if let Ok(found) = lookup_host((name.trim_end_matches('.'), 53)).await {
                servers.extend(found.into_iter().find(SocketAddr::is_ipv4));
            }
        }
        servers
    };
    timeout(Duration::from_secs(10), find)
        .await
        .unwrap_or_default()
}

/// Forgets the servers that do not answer. Without any, it asks a public one.
pub async fn address(host: &str, servers: &mut Vec<SocketAddr>) -> Result<Option<Ipv4Addr>> {
    while let Some(server) = servers.first() {
        match timeout(Duration::from_secs(3), ask(*server, host)).await {
            Ok(Ok(found)) => return Ok(found),
            _ => servers.remove(0),
        };
    }
    let found = public_lookup(host, "A").await?;
    Ok(found.iter().find_map(|address| address.parse().ok()))
}

async fn public_lookup(name: &str, kind: &str) -> Result<Vec<String>> {
    let answer: Value = client()
        .build()?
        .get("https://1.1.1.1/dns-query")
        .query(&[("name", name), ("type", kind)])
        .header(header::ACCEPT, "application/dns-json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let answers = answer["Answer"].as_array().into_iter().flatten();
    Ok(answers
        .filter_map(|answer| Some(answer["data"].as_str()?.to_owned()))
        .collect())
}

async fn ask(server: SocketAddr, host: &str) -> Result<Option<Ipv4Addr>> {
    let mut id = [0; 2];
    getrandom::fill(&mut id).map_err(|error| anyhow::anyhow!("No random numbers: {error}"))?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.connect(server).await?;
    socket.send(&question(id, host)).await?;
    let mut reply = [0; 1500];
    let size = socket.recv(&mut reply).await?;
    answer(id, &reply[..size])
}

/// Asks for the IPv4 address, as RFC 1035 describes it.
fn question(id: [u8; 2], host: &str) -> Vec<u8> {
    let mut question = vec![id[0], id[1], 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in host.split('.') {
        question.push(label.len() as u8);
        question.extend(label.bytes());
    }
    question.extend([0, 0, 1, 0, 1]);
    question
}

/// Reads the first address, or none if there is no such name.
fn answer(id: [u8; 2], reply: &[u8]) -> Result<Option<Ipv4Addr>> {
    let byte = |at: usize| reply.get(at).copied().context("The answer is too short");
    let number =
        |at: usize| Ok::<_, anyhow::Error>(byte(at)? as usize * 256 + byte(at + 1)? as usize);
    let after_name = |mut at: usize| loop {
        match byte(at)? {
            0 => return Ok::<_, anyhow::Error>(at + 1),
            length @ 1..64 => at += 1 + length as usize,
            192.. => return Ok(at + 2),
            _ => bail!("The answer makes no sense"),
        }
    };
    ensure!(
        [byte(0)?, byte(1)?] == id,
        "The answer is for somebody else"
    );
    // Some networks answer in the place of the server, from what they heard before.
    ensure!(byte(2)? & 0x84 == 0x84, "The answer is not from the server");
    match byte(3)? & 15 {
        0 => {}
        3 => return Ok(None),
        code => bail!("The server answered with error {code}"),
    }
    let mut at = 12;
    for _ in 0..number(4)? {
        at = after_name(at)? + 4;
    }
    for _ in 0..number(6)? {
        at = after_name(at)?;
        let (kind, length) = (number(at)?, number(at + 8)?);
        at += 10;
        if (kind, length) == (1, 4) {
            return Ok(Some(Ipv4Addr::new(
                byte(at)?,
                byte(at + 1)?,
                byte(at + 2)?,
                byte(at + 3)?,
            )));
        }
        at += length;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: [u8; 2] = [7, 9];

    /// A server's reply with these records: their kind and content.
    fn reply(flags: [u8; 2], records: &[(u8, &[u8])]) -> Vec<u8> {
        let mut reply = question(ID, "pc.example.ts.net");
        reply[2..4].copy_from_slice(&flags);
        reply[7] = records.len() as u8;
        for (kind, content) in records {
            reply.extend([192, 12, 0, *kind, 0, 1, 0, 0, 0, 60]);
            reply.extend([0, content.len() as u8]);
            reply.extend(*content);
        }
        reply
    }

    #[test]
    fn answers_are_read() {
        let found = reply([0x84, 0], &[(5, &[1, 97, 0]), (1, &[10, 1, 2, 3])]);
        let address = answer(ID, &found).unwrap();
        assert_eq!(address, Some(Ipv4Addr::new(10, 1, 2, 3)));
        for none in [reply([0x84, 3], &[]), reply([0x84, 0], &[(28, &[0; 16])])] {
            assert_eq!(answer(ID, &none).unwrap(), None);
        }
        // From a cache, refused, and for another question.
        assert!(answer(ID, &reply([0x80, 3], &[])).is_err());
        assert!(answer(ID, &reply([0x84, 5], &[])).is_err());
        assert!(answer([1, 2], &found).is_err());
    }

    #[test]
    fn broken_answers_end() {
        let whole = reply([0x84, 0], &[(5, &[1, 97, 0]), (1, &[10, 1, 2, 3])]);
        for end in 0..whole.len() {
            assert!(answer(ID, &whole[..end]).is_err(), "{end}");
        }
        for at in 2..whole.len() {
            for value in 0..=255 {
                let mut broken = whole.clone();
                broken[at] = value;
                let _ = answer(ID, &broken);
            }
        }
    }

    #[tokio::test]
    async fn a_silent_server_is_forgotten() {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let silent = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let (good, bad) = (server.local_addr().unwrap(), silent.local_addr().unwrap());
        let answering = tokio::spawn(async move {
            let mut asked = [0; 512];
            let (size, from) = server.recv_from(&mut asked).await.unwrap();
            assert!(asked[..size].ends_with(b"\x02ts\x03net\0\0\x01\0\x01"));
            let mut reply = reply([0x84, 0], &[(1, &[10, 1, 2, 3])]);
            reply[..2].copy_from_slice(&asked[..2]);
            server.send_to(&reply, from).await.unwrap();
        });
        let mut servers = vec![bad, good];
        let found = address("pc.example.ts.net", &mut servers).await.unwrap();
        assert_eq!(found, Some(Ipv4Addr::new(10, 1, 2, 3)));
        assert_eq!(servers, [good]);
        answering.await.unwrap();
    }
}
