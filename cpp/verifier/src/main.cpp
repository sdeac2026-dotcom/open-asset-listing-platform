// verifier: independently re-executes a Rust engine command journal and
// proves byte-identical determinism (FR-T10, Gate G2 evidence).
//
// Usage: verifier <fixtures_dir>
//   Reads  <fixtures_dir>/config.json
//          <fixtures_dir>/command_log.jsonl
//   Proves event log and state hash match the Rust engine's output
//   (<fixtures_dir>/event_log.jsonl, <fixtures_dir>/state_hash.txt).
// Exit code 0 = identical; 1 = divergence (prints the first diff).

#include "engine.hpp"
#include "json.hpp"

#include <cstdio>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

using namespace oalp;

static std::string read_file(const std::string& path, bool& ok) {
    std::ifstream in(path, std::ios::binary);
    if (!in) {
        ok = false;
        return "";
    }
    std::ostringstream ss;
    ss << in.rdbuf();
    ok = true;
    return ss.str();
}

int main(int argc, char** argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: %s <fixtures_dir>\n", argv[0]);
        return 2;
    }
    std::string dir = argv[1];
    bool ok = false;

    std::string config_text = read_file(dir + "/config.json", ok);
    if (!ok) { fprintf(stderr, "missing config.json\n"); return 2; }
    std::string command_log = read_file(dir + "/command_log.jsonl", ok);
    if (!ok) { fprintf(stderr, "missing command_log.jsonl\n"); return 2; }
    std::string expected_events = read_file(dir + "/event_log.jsonl", ok);
    if (!ok) { fprintf(stderr, "missing event_log.jsonl\n"); return 2; }
    std::string expected_hash = read_file(dir + "/state_hash.txt", ok);
    if (!ok) { fprintf(stderr, "missing state_hash.txt\n"); return 2; }

    JsonPtr config_json = Json::parse(config_text);
    MarketConfig config;
    if (!config_json || !MatchingCore::parse_config(config_json, config)) {
        fprintf(stderr, "invalid config.json\n");
        return 2;
    }
    MatchingCore core("BASE/QUOTE", config);

    // Re-execute the command journal.
    size_t line_no = 0;
    size_t commands = 0;
    std::istringstream log(command_log);
    std::string line;
    while (std::getline(log, line)) {
        ++line_no;
        if (line.empty()) continue;
        JsonPtr cmd = Json::parse(line);
        if (!cmd || !cmd->is_object()) {
            fprintf(stderr, "line %zu: unparseable command\n", line_no);
            return 1;
        }
        const JsonPtr* type = cmd->find("type");
        if (!type || !(*type)->is_string()) return 1;
        std::string t = (*type)->str();
        ++commands;
        if (t == "place") {
            PlaceOrder order;
            const JsonPtr* oj = cmd->find("order");
            if (!oj || !MatchingCore::parse_place_order(*oj, order)) {
                fprintf(stderr, "line %zu: bad place command\n", line_no);
                return 1;
            }
            core.place(order);
        } else if (t == "cancel") {
            const JsonPtr* oid = cmd->find("order_id");
            const JsonPtr* ts = cmd->find("ts");
            if (!oid || !ts) return 1;
            core.cancel((*oid)->as_u64(), (*ts)->as_u64());
        } else if (t == "set_status") {
            const JsonPtr* st = cmd->find("status");
            const JsonPtr* ts = cmd->find("ts");
            if (!st || !ts) return 1;
            MarketStatus status;
            std::string s = (*st)->str();
            if (s == "open") status = MarketStatus::Open;
            else if (s == "post_only") status = MarketStatus::PostOnly;
            else if (s == "halted") status = MarketStatus::Halted;
            else return 1;
            core.set_status(status, (*ts)->as_u64());
        } else if (t == "set_config") {
            const JsonPtr* cfg = cmd->find("config");
            const JsonPtr* ts = cmd->find("ts");
            if (!cfg || !ts) return 1;
            MarketConfig new_config;
            if (!MatchingCore::parse_config(*cfg, new_config)) return 1;
            core.set_config(new_config, (*ts)->as_u64());
        } else {
            fprintf(stderr, "line %zu: unknown command type %s\n", line_no, t.c_str());
            return 1;
        }
    }

    // Byte-for-byte comparison of the journal.
    std::string produced = core.event_log_json();
    std::string hash = core.state_hash();
    // Trim trailing whitespace from expected hash.
    while (!expected_hash.empty() &&
           (expected_hash.back() == '\n' || expected_hash.back() == '\r' || expected_hash.back() == ' '))
        expected_hash.pop_back();

    bool journal_same = produced == expected_events;
    bool hash_same = hash == expected_hash;

    if (journal_same && hash_same) {
        printf("PASS: %zu commands, %zu events, %llu fills, state_hash=%s\n", commands,
               core.events().size(), (unsigned long long)core.fill_count(), hash.c_str());
        return 0;
    }

    if (!journal_same) {
        // Find and show the first diverging event.
        std::vector<std::string> produced_lines, expected_lines;
        std::istringstream a(produced), b(expected_events);
        std::string l;
        while (std::getline(a, l)) produced_lines.push_back(l);
        while (std::getline(b, l)) expected_lines.push_back(l);
        size_t n = std::min(produced_lines.size(), expected_lines.size());
        for (size_t i = 0; i <= n; ++i) {
            if (i == n || produced_lines[i] != expected_lines[i]) {
                printf("FAIL: journal diverges at event %zu\n", i + 1);
                if (i < produced_lines.size())
                    printf("  C++  : %s\n", produced_lines[i].c_str());
                if (i < expected_lines.size())
                    printf("  Rust : %s\n", expected_lines[i].c_str());
                break;
            }
        }
        printf("  counts: C++ %zu events, Rust %zu events\n", produced_lines.size(),
               expected_lines.size());
    }
    if (!hash_same) {
        printf("FAIL: state hash mismatch\n  C++  : %s\n  Rust : %s\n", hash.c_str(),
               expected_hash.c_str());
    }
    return 1;
}
