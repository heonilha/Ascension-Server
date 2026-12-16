// AscensionMovement.h
// 서버(GCC)·봇·언리얼 클라이언트(MSVC)가 함께 쓰는 이동 계산. 같은 입력이면 같은 결과가 나와야 한다.
//
// - 서버는 클라이언트가 보낸 입력(C_Input)으로 이 코드를 돌려 위치를 정한다(서버 권한).
// - 클라이언트는 같은 코드로 미리 움직이고(예측), 서버 확정 상태(S_MoveAck)를 받으면 그 뒤 입력을 다시 돌려 맞춘다(재조정).
// - 60Hz 고정 틱. 프레임 길이와 무관하게 입력 하나 = 1틱이다.
// - 지형은 서버용 충돌 파일(data/CombatLab.txt)을 읽은 볼록 다각형 기둥(zMin~zMax)이다. 캐릭터는 반지름 32cm 원.
// - v20 고지대: 기둥 윗면이 바닥이다. 발 높이 z·수직 속도 vz, 45cm 이하 계단은 걸어서 오르내리고,
//   그보다 높은 곳에서는 떨어진다(중력). 점프는 땅에서만. 경사로는 낮은 계단으로 만든다.
//
// 규칙: 프로토콜 파일과 같이 C++20 범위만 쓰고, 서버 원본을 고치면 클라이언트 복사본도 같이 갱신한다.
#pragma once

#include "AscensionProtocol.h"

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdlib>
#include <sstream>
#include <string>
#include <vector>

namespace asc::move
{
    inline constexpr int kTickRate = 60;
    inline constexpr float kTick = 1.f / kTickRate;

    // 1인 데모(ACLHero)와 같은 값: 달리기 450cm/s, UE 기본 가속·제동 2048cm/s²
    inline constexpr float kRunSpeed = 450.f;
    inline constexpr float kAcceleration = 2048.f;
    inline constexpr float kBraking = 2048.f;
    inline constexpr float kRadius = 32.f;     // 주인공 캡슐 반지름
    inline constexpr float kHalfHeight = 88.f; // 캡슐 반높이
    inline constexpr float kGroundZ = 90.f;    // z=0 바닥에 선 캡슐 중심 높이

    // 회피: 0.65초(39틱) 동안 300cm. 거리 곡선은 1인 데모와 같다(천천히 시작·끝).
    inline constexpr int kDodgeTicks = 39;
    inline constexpr float kDodgeDistance = 300.f;
    // v23 데모: 재사용 대기 없음(구르기가 끝나면 바로 다시 구른다). 값은 구르기 길이(0.65초)이고, 클라이언트 실제 시간
    // 검사(0.65초)가 항상 더 엄격하도록 2틱 짧게 둔다. 기획 D-18의 5초로 돌리려면 kTickRate * 5 - 2와 서버 규칙 5000ms.
    inline constexpr int kDodgeCooldownTicks = kDodgeTicks - 2;

    // v20 고지대: 걸어서 오르는 한 칸 높이, 중력·점프(UE 기본값), 캡슐 전체 높이
    inline constexpr float kStepUp = 45.f;
    inline constexpr float kGravity = 980.f;
    inline constexpr float kJumpSpeed = 420.f; // 최고 약 90cm
    inline constexpr float kBodyHeight = 2.f * kHalfHeight;

    inline constexpr std::uint8_t kInputDodge = 1;
    inline constexpr std::uint8_t kInputJump = 2; // v20
    inline constexpr std::uint8_t kInputSprint = 4; // v28 ToR: 뛰기(Shift)를 누르고 있음. Input::sprintSpeed가 0이면 무시

    // v28 ToR 대전(12.14 데모 조작감과 같게): 뛰기 750cm/s, 점프 1.2m·0.8초(중력 1.6배). 다른 게임은 기본값 그대로
    inline constexpr float kTorSprintSpeed = 750.f;
    inline constexpr float kTorJumpSpeed = 620.f;
    inline constexpr float kTorGravity = kGravity * 1.6f;

    struct Vec2
    {
        float x = 0.f, y = 0.f;
    };

    struct Obstacle
    {
        std::string name;
        bool blocking = false; // 윗면이 계단 높이(45cm)보다 높다. 공격 엄폐 판정용(파일 플래그 비트 1)
        bool noStep = false;   // v20: 낮아도 올라설 수 없다(모닥불·균열 턱). 파일 플래그 비트 2
        float zMin = 0.f, zMax = 0.f;
        std::vector<Vec2> polygon; // 반시계 볼록 다각형(cm)
        // v22: 다각형의 경계 상자. 2km 맵의 장애물 수천 개 중 먼 것을 거리 계산 없이 건너뛴다(결과는 같다).
        // 파일에서 읽을 때 채운다. 채우지 않은 장애물은 무한대라 건너뛰지 않는다.
        float minX = -1e30f, minY = -1e30f, maxX = 1e30f, maxY = 1e30f;
    };

    // (x, y)가 장애물 경계 상자에서 margin보다 멀다 = 다각형까지 거리도 margin보다 멀다
    inline bool FarFrom(const Obstacle& o, float x, float y, float margin)
    {
        return x < o.minX - margin || x > o.maxX + margin || y < o.minY - margin || y > o.maxY + margin;
    }

    struct World
    {
        std::vector<Obstacle> obstacles;
        // 12.16 칸 색인: 4m 칸마다 가까운(경계 상자 + kIndexMargin) 장애물 번호(오름차순). 장애물 수만 개인 지표면 격자
        // 충돌 파일에서도 한 걸음에 근처 것만 본다. 번호 순서는 전체 순회와 같아서 서버·클라이언트 결과가 같다.
        // ParseWorld가 채운다. obstacles를 따로 고치면 indexed 수가 달라져 전체 순회로 돌아간다.
        float cellX0 = 0.f, cellY0 = 0.f;
        int cols = 0, rows = 0;
        std::size_t indexed = 0;
        std::vector<std::vector<std::uint32_t>> cells;
    };

    inline constexpr float kIndexCell = 400.f;
    inline constexpr float kIndexMargin = 150.f; // kRadius(34) + 한 틱에 밀려날 수 있는 거리보다 넉넉히

    inline void BuildIndex(World& world)
    {
        world.cells.clear();
        world.indexed = 0;
        world.cols = world.rows = 0;
        if (world.obstacles.empty()) return;
        float x0 = 1e30f, y0 = 1e30f, x1 = -1e30f, y1 = -1e30f;
        for (const Obstacle& o : world.obstacles)
        {
            if (o.minX < -1e29f || o.maxX > 1e29f || o.minY < -1e29f || o.maxY > 1e29f) return; // 경계 상자 없는 장애물: 색인 안 씀
            x0 = std::min(x0, o.minX - kIndexMargin);
            y0 = std::min(y0, o.minY - kIndexMargin);
            x1 = std::max(x1, o.maxX + kIndexMargin);
            y1 = std::max(y1, o.maxY + kIndexMargin);
        }
        const int cols = int(std::ceil((x1 - x0) / kIndexCell)) + 1, rows = int(std::ceil((y1 - y0) / kIndexCell)) + 1;
        if (cols <= 0 || rows <= 0 || double(cols) * rows > 4.0e6) return;
        world.cellX0 = x0;
        world.cellY0 = y0;
        world.cols = cols;
        world.rows = rows;
        world.cells.assign(std::size_t(cols) * rows, {});
        for (std::size_t i = 0; i < world.obstacles.size(); ++i)
        {
            const Obstacle& o = world.obstacles[i];
            const int cx0 = int((o.minX - kIndexMargin - x0) / kIndexCell), cx1 = int((o.maxX + kIndexMargin - x0) / kIndexCell);
            const int cy0 = int((o.minY - kIndexMargin - y0) / kIndexCell), cy1 = int((o.maxY + kIndexMargin - y0) / kIndexCell);
            for (int cy = std::max(cy0, 0); cy <= std::min(cy1, rows - 1); ++cy)
                for (int cx = std::max(cx0, 0); cx <= std::min(cx1, cols - 1); ++cx)
                    world.cells[std::size_t(cy) * cols + cx].push_back(std::uint32_t(i));
        }
        world.indexed = world.obstacles.size();
    }

    // (x, y) 근처(kIndexMargin 안) 장애물을 번호 순서로 f에 넘긴다. 색인이 없으면 전부
    template <class F>
    inline void ForNear(const World& world, float x, float y, F&& f)
    {
        if (world.indexed != world.obstacles.size() || world.cols == 0)
        {
            for (const Obstacle& o : world.obstacles) f(o);
            return;
        }
        if (!(x >= world.cellX0 && y >= world.cellY0)) return; // 모든 장애물에서 멀다(NaN도)
        const int cx = int((x - world.cellX0) / kIndexCell), cy = int((y - world.cellY0) / kIndexCell);
        if (cx >= world.cols || cy >= world.rows) return;
        for (const std::uint32_t i : world.cells[std::size_t(cy) * world.cols + cx]) f(world.obstacles[i]);
    }

    struct Input
    {
        float moveX = 0.f, moveY = 0.f; // 월드 좌표 이동 방향, 길이 1 이하
        std::uint8_t flags = 0;
        float dodgeX = 0.f, dodgeY = 0.f; // 회피 방향(flags에 kInputDodge일 때)
        // v19 이동 속도 배율(민첩, SpeedScaleFor). 패킷에는 없다: 서버와 클라이언트가 각자 같은 스탯으로 계산한다
        float speedScale = 1.f;
        // v28 게임별 조정(패킷에는 없다: 서버와 클라이언트가 같은 방 설정으로 채운다). 기본값 = v20 그대로
        float sprintSpeed = 0.f;     // 0 = 뛰기 없음
        float jumpSpeed = kJumpSpeed;
        float gravity = kGravity;
    };

    // v28: ToR 대전 이동(뛰기·높은 점프)
    inline void UseTorTuning(Input& in)
    {
        in.sprintSpeed = kTorSprintSpeed;
        in.jumpSpeed = kTorJumpSpeed;
        in.gravity = kTorGravity;
    }

    // v19(기획 12.05 G13): 민첩 1당 이동 속도 +0.2%. 시작 민첩 5가 기준(1배)이고 최대 1.5배
    inline float SpeedScaleFor(int agility)
    {
        return std::clamp(1.f + static_cast<float>(agility - 5) * 0.002f, 1.f, 1.5f);
    }

    struct State
    {
        float x = 0.f, y = 0.f, vx = 0.f, vy = 0.f;
        std::uint16_t dodgeTick = 0; // 0 = 회피 아님, 1~kDodgeTicks = 다음에 진행할 회피 틱
        std::uint16_t cooldown = 0;  // 다음 회피까지 남은 틱
        float dodgeX = 0.f, dodgeY = 0.f;
        float z = 0.f, vz = 0.f; // v20: 발 높이(바닥 0)·수직 속도
    };

    inline proto::MoveSimState ToProto(const State& s)
    {
        return {s.x, s.y, s.vx, s.vy, s.dodgeTick, s.cooldown, s.dodgeX, s.dodgeY, s.z, s.vz};
    }

    inline State FromProto(const proto::MoveSimState& p)
    {
        return {p.x, p.y, p.vx, p.vy, p.dodgeTick, p.cooldown, p.dodgeX, p.dodgeY, p.z, p.vz};
    }

    // ---- 지형 ----

    // 서버용 충돌 파일 내용을 읽는다. 실패하면 false와 이유.
    inline bool ParseWorld(const std::string& text, World& out, std::string& error)
    {
        out.obstacles.clear();
        std::istringstream lines(text);
        std::string line;
        int version = 0, lineNumber = 0;
        while (std::getline(lines, line))
        {
            ++lineNumber;
            if (line.empty() || line[0] == '#') continue;
            std::istringstream in(line);
            std::string kind;
            in >> kind;
            if (kind == "version") in >> version;
            if (kind != "obstacle") continue;
            Obstacle o;
            int blocking = 0;
            std::size_t count = 0;
            in >> o.name >> blocking >> o.zMin >> o.zMax >> count;
            o.blocking = (blocking & 1) != 0;
            o.noStep = (blocking & 2) != 0;
            if (!in || count < 3 || count > 64)
            {
                error = "obstacle line " + std::to_string(lineNumber);
                return false;
            }
            o.polygon.resize(count);
            for (Vec2& v : o.polygon) in >> v.x >> v.y;
            if (!in)
            {
                error = "obstacle vertices line " + std::to_string(lineNumber);
                return false;
            }
            o.minX = o.maxX = o.polygon[0].x;
            o.minY = o.maxY = o.polygon[0].y;
            for (const Vec2& v : o.polygon)
            {
                o.minX = std::min(o.minX, v.x);
                o.maxX = std::max(o.maxX, v.x);
                o.minY = std::min(o.minY, v.y);
                o.maxY = std::max(o.maxY, v.y);
            }
            out.obstacles.push_back(std::move(o));
        }
        if (version != 1 || out.obstacles.empty())
        {
            error = "version " + std::to_string(version) + " or no obstacles";
            return false;
        }
        BuildIndex(out);
        return true;
    }

    // 점에서 볼록 다각형 경계까지 거리(안쪽이면 음수). outward가 있으면 밀어낼 방향(바깥쪽 단위 벡터).
    inline float SignedDistance(Vec2 p, const std::vector<Vec2>& polygon, Vec2* outward = nullptr)
    {
        bool inside = true;
        float best = 1e30f, insideBest = 1e30f;
        Vec2 bestPoint{}, insideNormal{};
        const std::size_t n = polygon.size();
        for (std::size_t i = 0; i < n; ++i)
        {
            const Vec2 a = polygon[i], b = polygon[(i + 1) % n];
            const float ex = b.x - a.x, ey = b.y - a.y, px = p.x - a.x, py = p.y - a.y;
            const float cross = ex * py - ey * px;
            const float length = std::sqrt(ex * ex + ey * ey);
            if (cross < 0.f) inside = false;
            // 안쪽에 있을 때 가장 가까운 변의 바깥 법선(반시계 다각형: (ey, -ex))
            const float edgeDistance = cross / length;
            if (edgeDistance < insideBest)
            {
                insideBest = edgeDistance;
                insideNormal = {ey / length, -ex / length};
            }
            const float t = std::clamp((px * ex + py * ey) / (length * length), 0.f, 1.f);
            const float qx = a.x + t * ex, qy = a.y + t * ey;
            const float d = std::sqrt((p.x - qx) * (p.x - qx) + (p.y - qy) * (p.y - qy));
            if (d < best)
            {
                best = d;
                bestPoint = {qx, qy};
            }
        }
        if (inside)
        {
            if (outward) *outward = insideNormal;
            return -insideBest;
        }
        if (outward && best > 1e-6f) *outward = {(p.x - bestPoint.x) / best, (p.y - bestPoint.y) / best};
        return best;
    }

    // v20: 발 높이 feetZ인 캡슐을 막는 장애물. 윗면이 발+계단 높이보다 높고 머리 아래에서 시작하는 것.
    // 그보다 낮은 받침은 올라서고(계단), 머리 위 구조물 아래로는 지나간다. noStep은 위에 서 있지 않으면 늘 막는다.
    inline bool SolidAt(const Obstacle& o, float feetZ)
    {
        if (o.zMin >= feetZ + kBodyHeight) return false;
        return o.noStep ? o.zMax > feetZ + 5.f : o.zMax > feetZ + kStepUp;
    }

    // 지면(z=0)에 선 캡슐 기준. 몬스터 경로·스폰 검사처럼 높이를 모르는 곳에서 쓴다.
    inline bool Solid(const Obstacle& o)
    {
        return SolidAt(o, 0.f);
    }

    // v20: (x, y)에서 발 높이 feetZ인 캐릭터가 설 바닥 높이. 0과, 중심이 다각형 안이고 윗면이 발+계단 높이 이하인
    // 기둥 윗면 중 가장 높은 값.
    inline float FloorHeight(const World& world, float x, float y, float feetZ)
    {
        float floor = 0.f;
        ForNear(world, x, y, [&](const Obstacle& o) {
            if (o.zMax <= floor || o.zMax > feetZ + kStepUp || FarFrom(o, x, y, 0.f)) return;
            if (SignedDistance({x, y}, o.polygon) < 0.f) floor = o.zMax;
        });
        return floor;
    }

    // 원(반지름 kRadius)을 장애물 밖으로 밀어내고, 벽을 향하는 속도 성분을 없앤다(벽 따라 미끄러짐).
    inline void ResolveCollisions(State& s, const World& world)
    {
        for (int iteration = 0; iteration < 4; ++iteration)
        {
            bool moved = false;
            ForNear(world, s.x, s.y, [&](const Obstacle& o) {
                if (!SolidAt(o, s.z) || FarFrom(o, s.x, s.y, kRadius)) return;
                Vec2 normal{};
                const float d = SignedDistance({s.x, s.y}, o.polygon, &normal);
                if (d >= kRadius) return;
                const float push = kRadius - d;
                s.x += normal.x * push;
                s.y += normal.y * push;
                const float into = s.vx * normal.x + s.vy * normal.y;
                if (into < 0.f)
                {
                    s.vx -= normal.x * into;
                    s.vy -= normal.y * into;
                }
                moved = true;
            });
            if (!moved) break;
        }
    }

    inline float DodgeCurve(float a)
    {
        constexpr float twoPi = 6.28318530717958647692f;
        return kDodgeDistance * (a - std::sin(twoPi * a) / twoPi);
    }

    // 1틱 진행.
    inline void Step(State& s, const Input& input, const World& world)
    {
        if (s.cooldown > 0) --s.cooldown;

        // v20: 이 틱을 땅에서 시작했는가(떨어지는 중이 아니고 바닥에 닿아 있음)
        bool onGround = s.vz <= 0.f && s.z - FloorHeight(world, s.x, s.y, s.z) <= 0.5f;
        if ((input.flags & kInputJump) && onGround && s.dodgeTick == 0)
        {
            s.vz = std::isfinite(input.jumpSpeed) ? std::clamp(input.jumpSpeed, 0.f, 1000.f) : kJumpSpeed;
            onGround = false;
        }

        if ((input.flags & kInputDodge) && s.dodgeTick == 0 && s.cooldown == 0)
        {
            const float length = std::sqrt(input.dodgeX * input.dodgeX + input.dodgeY * input.dodgeY);
            if (length > 1e-3f && std::isfinite(length))
            {
                s.dodgeX = input.dodgeX / length;
                s.dodgeY = input.dodgeY / length;
                s.dodgeTick = 1;
                s.cooldown = kDodgeCooldownTicks;
                s.vx = s.vy = 0.f; // 1인 데모처럼 회피 시작 때 달리기 속도를 버린다
            }
        }

        if (s.dodgeTick > 0)
        {
            const float a0 = static_cast<float>(s.dodgeTick - 1) / kDodgeTicks, a1 = static_cast<float>(s.dodgeTick) / kDodgeTicks;
            const float step = DodgeCurve(a1) - DodgeCurve(a0);
            s.x += s.dodgeX * step;
            s.y += s.dodgeY * step;
            s.dodgeTick = s.dodgeTick >= kDodgeTicks ? 0 : static_cast<std::uint16_t>(s.dodgeTick + 1);
        }
        else
        {
            float mx = std::isfinite(input.moveX) ? input.moveX : 0.f, my = std::isfinite(input.moveY) ? input.moveY : 0.f;
            const float length = std::sqrt(mx * mx + my * my);
            if (length > 1.f)
            {
                mx /= length;
                my /= length;
            }
            if (length > 1e-3f)
            {
                // 목표 속도로 가속(최대 kAcceleration)
                const bool sprint = (input.flags & kInputSprint) && std::isfinite(input.sprintSpeed) && input.sprintSpeed > kRunSpeed;
                const float run = (sprint ? std::min(input.sprintSpeed, 1200.f) : kRunSpeed) * (std::isfinite(input.speedScale) ? std::clamp(input.speedScale, 1.f, 1.5f) : 1.f);
                const float dx = mx * run - s.vx, dy = my * run - s.vy;
                const float dv = std::sqrt(dx * dx + dy * dy), maxDv = kAcceleration * kTick;
                const float scale = dv > maxDv ? maxDv / dv : 1.f;
                s.vx += dx * scale;
                s.vy += dy * scale;
            }
            else
            {
                // 입력이 없으면 제동
                const float speed = std::sqrt(s.vx * s.vx + s.vy * s.vy), slowed = std::max(0.f, speed - kBraking * kTick);
                const float scale = speed > 1e-6f ? slowed / speed : 0.f;
                s.vx *= scale;
                s.vy *= scale;
            }
            s.x += s.vx * kTick;
            s.y += s.vy * kTick;
        }
        ResolveCollisions(s, world);

        // v20 높이: 땅에서는 계단 높이 안의 바닥에 붙고(오르내리기), 그보다 낮으면 떨어지기 시작한다.
        const float floor = FloorHeight(world, s.x, s.y, s.z);
        if (onGround && s.z - floor <= kStepUp)
        {
            s.z = floor;
            s.vz = 0.f;
            return;
        }
        s.vz -= (std::isfinite(input.gravity) ? std::clamp(input.gravity, 100.f, 5000.f) : kGravity) * kTick;
        s.z += s.vz * kTick;
        if (s.z <= floor)
        {
            s.z = floor;
            s.vz = 0.f;
        }
    }
}
