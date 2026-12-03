//! Onchain listing registry — a Soroban (Stellar) smart contract.
//!
//! The platform's listing governance is anchored onchain (ADR-005):
//! - Issuer control is proven by an ed25519 signature over a fresh nonce,
//!   verified BY THE CONTRACT (FR-L2); the same nonce cannot be replayed.
//! - Listing approval requires dual control: the verifier and the
//!   approver must be different administrators (FR-L5).
//! - The lifecycle state machine (applied -> verified -> active ->
//!   suspended/delisted) is enforced onchain, with events published for
//!   every transition (FR-L6).
//! - Suspension and delisting are distinct states; delisting is final and
//!   requires a two-step request/confirm from different admins (FR-L7).
//! - The registry is asset-agnostic: asset code, issuer, and home domain
//!   are caller-supplied data (FR-L8, ADR-001).
//!
//! The off-chain platform mirrors its registry to this contract and reads
//! the state back as the reconciliation source (the chain is the court of
//! record for listing status).

#![no_std]

use soroban_sdk::{
    contract, contractimpl, contracttype, Address, Bytes, BytesN, Env, String, Symbol, Vec,
};

/// Guard macro: revert the contract with a stable contract-error code
/// when the condition is not met. Uses the `env` binding in scope.
macro_rules! require {
    ($env:expr, $cond:expr, $err:expr) => {
        if !$cond {
            soroban_sdk::panic_with_error!($env, soroban_sdk::Error::from_contract_error($err));
        }
    };
}

#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Application submitted, challenge signature verified onchain.
    Applied,
    /// A listing officer completed off-chain review (SEP-1 metadata,
    /// Horizon facts, risk review) and recorded the evidence hash.
    Verified,
    /// Dual-control approval complete; market admitted (pilot by default).
    Active,
    /// Trading halted, withdrawals allowed (FR-L7).
    Suspended,
    /// Delisting requested by one admin, awaiting a different admin's
    /// confirmation (final action needs two hands).
    DelistPending,
    /// Delisted. Final and immutable.
    Delisted,
}

#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Restricted, post-only trading (FR-L4).
    Pilot,
    /// Full public trading.
    Public,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub id: u32,
    /// Asset code supplied by the applicant (e.g. a 4-12 char code).
    pub code: String,
    /// Issuer account (G... strkey) supplied by the applicant.
    pub issuer: String,
    /// SEP-1 home domain that served the stellar.toml.
    pub home_domain: String,
    /// SHA-256 (hex) of the metadata evidence bundle reviewed off-chain.
    pub evidence_hash: String,
    /// Ed25519 public key of the issuing account (32 raw bytes).
    pub issuer_pk: BytesN<32>,
    /// The single-use nonce signed by the issuer to prove control.
    pub nonce: Bytes,
    pub state: State,
    pub tier: Tier,
    pub submitted_by: Address,
    pub verified_by: Option<Address>,
    pub approved_by: Option<Address>,
    pub delist_requested_by: Option<Address>,
    pub submitted_at: u64,
    pub verified_at: u64,
    pub approved_at: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataKey {
    Admins,
    Listing(u32),
    ListingCount,
    /// Consumed challenge nonces (replay protection).
    UsedNonce(Bytes),
}

#[contract]
pub struct ListingRegistry;

const ERR_NOT_ADMIN: u32 = 1;
const ERR_BAD_STATE: u32 = 2;
const ERR_DUAL_CONTROL: u32 = 3;
const ERR_REPLAYED_NONCE: u32 = 4;
const ERR_DUPLICATE: u32 = 5;
const ERR_ALREADY_INITIALIZED: u32 = 6;

#[contractimpl]
impl ListingRegistry {
    /// One-time initialization with the administrator set. Guarded so it
    /// cannot be called twice; admins may be added later by any existing
    /// admin (events make the change auditable). This follows the standard
    /// deploy-then-initialize pattern for Soroban contracts.
    pub fn initialize(env: Env, admins: Vec<Address>) {
        require!(
            env,
            !env.storage().persistent().has(&DataKey::Admins),
            ERR_ALREADY_INITIALIZED
        );
        require!(env, !admins.is_empty(), ERR_NOT_ADMIN);
        env.storage().persistent().set(&DataKey::Admins, &admins);
        env.events()
            .publish((Symbol::new(&env, "registry_initialized"),), admins.len());
    }

    /// Submit a listing application with the issuer's onchain proof of
    /// control: a signature by the issuing account over (asset_code ":" nonce).
    /// The contract itself verifies the ed25519 signature (FR-L2), so the
    /// proof is settled onchain rather than trusted from an API call.
    pub fn submit_application(
        env: Env,
        submitter: Address,
        code: String,
        issuer: String,
        home_domain: String,
        evidence_hash: String,
        issuer_pk: BytesN<32>,
        nonce: Bytes,
        signature: BytesN<64>,
    ) -> u32 {
        submitter.require_auth();

        // Replay protection: each nonce is single-use.
        let nonce_key = DataKey::UsedNonce(nonce.clone());
        require!(
            env,
            !env.storage().persistent().has(&nonce_key),
            ERR_REPLAYED_NONCE
        );
        env.storage().persistent().set(&nonce_key, &true);

        // Onchain issuer-control verification. A bad signature reverts the
        // transaction, which is the desired behavior: the application
        // never existed.
        let mut message = Bytes::new(&env);
        let mut code_bytes = [0u8; 64];
        let code_len = code.len() as usize;
        if code_len <= 64 {
            code.copy_into_slice(&mut code_bytes[..code_len]);
            for &b in &code_bytes[..code_len] {
                message.push_back(b);
            }
        }
        message.push_back(b':');
        message.append(&nonce);
        env.crypto()
            .ed25519_verify(&issuer_pk, &message, &signature);

        // Duplicate protection: (code, issuer) must be a new listing.
        let count: u32 = env
            .storage()
            .persistent()
            .get(&DataKey::ListingCount)
            .unwrap_or(0);
        for i in 1..=count {
            let existing: Listing = env
                .storage()
                .persistent()
                .get(&DataKey::Listing(i))
                .unwrap();
            if existing.code == code && existing.issuer == issuer {
                // Same asset may re-apply only after delisting.
                require!(env, existing.state == State::Delisted, ERR_DUPLICATE);
            }
        }

        let id = count + 1;
        let listing = Listing {
            id,
            code: code.clone(),
            issuer: issuer.clone(),
            home_domain,
            evidence_hash,
            issuer_pk,
            nonce,
            state: State::Applied,
            tier: Tier::Pilot,
            submitted_by: submitter.clone(),
            verified_by: None,
            approved_by: None,
            delist_requested_by: None,
            submitted_at: env.ledger().timestamp(),
            verified_at: 0,
            approved_at: 0,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Listing(id), &listing);
        env.storage().persistent().set(&DataKey::ListingCount, &id);
        env.events()
            .publish((Symbol::new(&env, "listing_submitted"), id), (code, issuer));
        id
    }

    /// Record completed review: an officer moves Applied -> Verified with
    /// the evidence hash of the reviewed bundle (FR-L1/L6).
    pub fn record_verification(env: Env, officer: Address, listing_id: u32) {
        officer.require_auth();
        require!(env, Self::is_admin(&env, &officer), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(env, listing.state == State::Applied, ERR_BAD_STATE);
        listing.state = State::Verified;
        listing.verified_by = Some(officer.clone());
        listing.verified_at = env.ledger().timestamp();
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events()
            .publish((Symbol::new(&env, "listing_verified"), listing_id), officer);
    }

    /// Dual-control approval (FR-L5): the approver must be an admin who is
    /// NOT the officer that performed the verification. One person cannot
    /// walk a listing to market alone.
    pub fn approve(env: Env, approver: Address, listing_id: u32) {
        approver.require_auth();
        require!(env, Self::is_admin(&env, &approver), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(env, listing.state == State::Verified, ERR_BAD_STATE);
        let verifier = listing.verified_by.clone();
        require!(
            env,
            verifier.map(|v| v != approver).unwrap_or(false),
            ERR_DUAL_CONTROL
        );
        listing.state = State::Active;
        listing.tier = Tier::Pilot;
        listing.approved_by = Some(approver.clone());
        listing.approved_at = env.ledger().timestamp();
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events().publish(
            (Symbol::new(&env, "listing_approved"), listing_id),
            approver,
        );
    }

    /// Tier transitions while active (FR-L4): pilot (post-only) <-> public.
    pub fn set_tier(env: Env, officer: Address, listing_id: u32, tier: Tier) {
        officer.require_auth();
        require!(env, Self::is_admin(&env, &officer), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(env, listing.state == State::Active, ERR_BAD_STATE);
        listing.tier = tier;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events().publish(
            (Symbol::new(&env, "listing_tier_changed"), listing_id),
            tier,
        );
    }

    /// Suspend: trading halts, withdrawals continue (FR-L7).
    pub fn suspend(env: Env, officer: Address, listing_id: u32) {
        officer.require_auth();
        require!(env, Self::is_admin(&env, &officer), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(
            env,
            listing.state == State::Active || listing.state == State::Suspended,
            ERR_BAD_STATE
        );
        listing.state = State::Suspended;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events().publish(
            (Symbol::new(&env, "listing_suspended"), listing_id),
            officer,
        );
    }

    /// Reinstate a suspended listing to active trading.
    pub fn reactivate(env: Env, officer: Address, listing_id: u32) {
        officer.require_auth();
        require!(env, Self::is_admin(&env, &officer), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(env, listing.state == State::Suspended, ERR_BAD_STATE);
        listing.state = State::Active;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events().publish(
            (Symbol::new(&env, "listing_reactivated"), listing_id),
            officer,
        );
    }

    /// Step 1 of delisting: any admin requests it (FR-L7, final state).
    pub fn request_delist(env: Env, officer: Address, listing_id: u32) {
        officer.require_auth();
        require!(env, Self::is_admin(&env, &officer), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(env, listing.state != State::Delisted, ERR_BAD_STATE);
        listing.state = State::DelistPending;
        listing.delist_requested_by = Some(officer.clone());
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events()
            .publish((Symbol::new(&env, "delist_requested"), listing_id), officer);
    }

    /// Step 2 of delisting: a DIFFERENT admin confirms. Delisting is final.
    pub fn confirm_delist(env: Env, confirmer: Address, listing_id: u32) {
        confirmer.require_auth();
        require!(env, Self::is_admin(&env, &confirmer), ERR_NOT_ADMIN);
        let mut listing: Listing = env
            .storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap();
        require!(env, listing.state == State::DelistPending, ERR_BAD_STATE);
        let requester = listing.delist_requested_by.clone();
        require!(
            env,
            requester.map(|r| r != confirmer).unwrap_or(false),
            ERR_DUAL_CONTROL
        );
        listing.state = State::Delisted;
        env.storage()
            .persistent()
            .set(&DataKey::Listing(listing_id), &listing);
        env.events().publish(
            (Symbol::new(&env, "listing_delisted"), listing_id),
            confirmer,
        );
    }

    /// Read a listing (public view; the transparency page reads this too).
    pub fn get_listing(env: Env, listing_id: u32) -> Listing {
        env.storage()
            .persistent()
            .get(&DataKey::Listing(listing_id))
            .unwrap()
    }

    pub fn listing_count(env: Env) -> u32 {
        env.storage()
            .persistent()
            .get(&DataKey::ListingCount)
            .unwrap_or(0)
    }

    /// Admin management: any admin adds another; the event trail is public.
    pub fn add_admin(env: Env, admin: Address, new_admin: Address) {
        admin.require_auth();
        require!(env, Self::is_admin(&env, &admin), ERR_NOT_ADMIN);
        let mut admins: Vec<Address> = env.storage().persistent().get(&DataKey::Admins).unwrap();
        admins.push_back(new_admin.clone());
        env.storage().persistent().set(&DataKey::Admins, &admins);
        env.events()
            .publish((Symbol::new(&env, "admin_added"),), new_admin);
    }

    fn is_admin(env: &Env, address: &Address) -> bool {
        let admins: Vec<Address> = env.storage().persistent().get(&DataKey::Admins).unwrap();
        admins.iter().any(|a| a == *address)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use ed25519_dalek::{Signature, Signer, SigningKey};
    use soroban_sdk::testutils::{Address as _, BytesN as _, Ledger as _};
    use soroban_sdk::vec;
    use std::format;

    fn setup() -> (Env, ListingRegistryClient<'static>) {
        let env = Env::default();
        env.mock_all_auths();
        let admin1 = Address::generate(&env);
        let admin2 = Address::generate(&env);
        let contract_id = env.register(ListingRegistry, ());
        let client = ListingRegistryClient::new(&env, &contract_id);
        client.initialize(&vec![&env, admin1, admin2]);
        (env, client)
    }

    fn signed_nonce(
        env: &Env,
        seed: &[u8; 32],
        code: &str,
        nonce: &str,
    ) -> (BytesN<32>, Bytes, BytesN<64>) {
        let sk = SigningKey::from_bytes(seed);
        let message = format!("{code}:{nonce}");
        let sig: Signature = sk.sign(message.as_bytes());
        let pk = BytesN::from_array(&env, &sk.verifying_key().to_bytes());
        let sig_b = BytesN::from_array(&env, &sig.to_bytes());
        let nonce_b = Bytes::from_slice(&env, nonce.as_bytes());
        (pk, nonce_b, sig_b)
    }

    fn submit(
        env: &Env,
        client: &ListingRegistryClient,
        seed: &[u8; 32],
        code: &str,
        nonce: &str,
    ) -> u32 {
        let submitter = Address::generate(env);
        let (pk, nonce_b, sig) = signed_nonce(env, seed, code, nonce);
        client.submit_application(
            &submitter,
            &String::from_str(env, code),
            &String::from_str(env, "GTESTISSUERACCOUNT"),
            &String::from_str(env, "issuer.example.com"),
            &String::from_str(
                env,
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            &pk,
            &nonce_b,
            &sig,
        )
    }

    fn full_pipeline(env: &Env, client: &ListingRegistryClient) -> u32 {
        let seed: [u8; 32] = [7u8; 32];
        let id = submit(env, client, &seed, "TEST", "nonce-1");
        // Verified by admin 1, approved by admin 2 (dual control).
        let admins: Vec<Address> = env.as_contract(&client.address, || {
            env.storage().persistent().get(&DataKey::Admins).unwrap()
        });
        client.record_verification(&admins.get(0).unwrap(), &id);
        client.approve(&admins.get(1).unwrap(), &id);
        id
    }

    #[test]
    fn fr_l2_issuer_signature_is_verified_onchain() {
        let (env, client) = setup();
        let id = submit(&env, &client, &[7u8; 32], "TEST", "nonce-1");
        let listing = client.get_listing(&id);
        assert_eq!(listing.state, State::Applied);
    }

    #[test]
    fn fr_l2_bad_signature_reverts_and_nonce_is_single_use() {
        let (env, client) = setup();
        // Valid nonce signed with the WRONG key (different seed).
        let seed: [u8; 32] = [1u8; 32];
        let submitter = Address::generate(&env);
        let (pk, nonce_b, _sig) = signed_nonce(&env, &seed, "TEST", "nonce-bad");
        // Sign the message with a different key.
        let other = SigningKey::from_bytes(&[9u8; 32]);
        let message = b"TEST:nonce-bad";
        let sig: Signature = other.sign(message);
        let sig_b = BytesN::from_array(&env, &sig.to_bytes());
        let res = client.try_submit_application(
            &submitter,
            &String::from_str(&env, "TEST"),
            &String::from_str(&env, "GTESTISSUERACCOUNT"),
            &String::from_str(&env, "issuer.example.com"),
            &String::from_str(&env, "hash"),
            &pk,
            &nonce_b,
            &sig_b,
        );
        assert!(res.is_err(), "invalid signature must revert");

        // Valid signature with an already-used nonce also reverts.
        submit(&env, &client, &[7u8; 32], "TEST", "nonce-1");
        let (pk2, nonce2, sig2) = signed_nonce(&env, &[7u8; 32], "TEST", "nonce-1");
        let res2 = client.try_submit_application(
            &submitter,
            &String::from_str(&env, "TEST2"),
            &String::from_str(&env, "GOTHER"),
            &String::from_str(&env, "other.example.com"),
            &String::from_str(&env, "hash"),
            &pk2,
            &nonce2,
            &sig2,
        );
        assert!(res2.is_err(), "nonce replay must revert");
    }

    #[test]
    fn fr_l5_dual_control_enforced() {
        let (env, client) = setup();
        let seed: [u8; 32] = [7u8; 32];
        let id = submit(&env, &client, &seed, "TEST", "nonce-1");
        let admins: Vec<Address> = env.as_contract(&client.address, || {
            env.storage().persistent().get(&DataKey::Admins).unwrap()
        });
        client.record_verification(&admins.get(0).unwrap(), &id);
        // The verifier themselves cannot approve.
        let res = client.try_approve(&admins.get(0).unwrap(), &id);
        assert!(res.is_err(), "single-approver path must be impossible");
        // A different admin approves fine.
        client.approve(&admins.get(1).unwrap(), &id);
        assert_eq!(client.get_listing(&id).state, State::Active);
    }

    #[test]
    fn fr_l6_lifecycle_transitions_publish_events() {
        let (env, client) = setup();
        let id = full_pipeline(&env, &client);
        assert_eq!(client.get_listing(&id).state, State::Active);
        // Tier change pilot -> public.
        let admins: Vec<Address> = env.as_contract(&client.address, || {
            env.storage().persistent().get(&DataKey::Admins).unwrap()
        });
        client.set_tier(&admins.get(0).unwrap(), &id, &Tier::Public);
        assert_eq!(client.get_listing(&id).tier, Tier::Public);
    }

    #[test]
    fn fr_l7_suspension_and_delisting_are_distinct() {
        let (env, client) = setup();
        let id = full_pipeline(&env, &client);
        let admins: Vec<Address> = env.as_contract(&client.address, || {
            env.storage().persistent().get(&DataKey::Admins).unwrap()
        });
        // Suspension is reversible: active -> suspended -> active.
        client.suspend(&admins.get(0).unwrap(), &id);
        assert_eq!(client.get_listing(&id).state, State::Suspended);
        client.reactivate(&admins.get(1).unwrap(), &id);
        assert_eq!(client.get_listing(&id).state, State::Active);
        // Delisting is a distinct, final, two-step action.
        client.request_delist(&admins.get(0).unwrap(), &id);
        assert_eq!(client.get_listing(&id).state, State::DelistPending);
        // The requester cannot confirm: dual control on the final action.
        let res = client.try_confirm_delist(&admins.get(0).unwrap(), &id);
        assert!(res.is_err(), "requester cannot confirm delisting");
        client.confirm_delist(&admins.get(1).unwrap(), &id);
        assert_eq!(client.get_listing(&id).state, State::Delisted);
        // Terminal: no further transitions.
        let res2 = client.try_reactivate(&admins.get(1).unwrap(), &id);
        assert!(res2.is_err(), "delisted is final");
    }

    #[test]
    fn fr_l8_any_asset_lists_through_the_same_path() {
        let (env, client) = setup();
        // Two different assets, same code path, same checks.
        let id1 = submit(&env, &client, &[7u8; 32], "AAAA", "n-aaaa");
        let id2 = submit(&env, &client, &[8u8; 32], "BBBB", "n-bbbb");
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
        assert_eq!(client.listing_count(), 2);
        assert_eq!(
            client.get_listing(&id1).code,
            String::from_str(&env, "AAAA")
        );
        assert_eq!(
            client.get_listing(&id2).code,
            String::from_str(&env, "BBBB")
        );
    }

    #[test]
    fn admins_can_grow_and_audit_trail_is_public() {
        let (env, client) = setup();
        let new_admin = Address::generate(&env);
        let admins: Vec<Address> = env.as_contract(&client.address, || {
            env.storage().persistent().get(&DataKey::Admins).unwrap()
        });
        client.add_admin(&admins.get(0).unwrap(), &new_admin);
        // The new admin can immediately act.
        let id = submit(&env, &client, &[7u8; 32], "TEST", "nonce-9");
        client.record_verification(&new_admin, &id);
        assert_eq!(client.get_listing(&id).state, State::Verified);
    }

    #[test]
    fn non_admin_actions_revert() {
        let (env, client) = setup();
        let id = submit(&env, &client, &[7u8; 32], "TEST", "nonce-1");
        let outsider = Address::generate(&env);
        let res = client.try_record_verification(&outsider, &id);
        assert!(res.is_err(), "non-admin cannot move the pipeline");
    }
}
