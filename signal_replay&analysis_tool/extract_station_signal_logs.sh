#!/usr/bin/env bash

set -euo pipefail

log_path="/home/service-signal-logs/bg"
station_code="092576403"
output_file=""
with_line_number=0
log_date=""
keywords=()

usage() {
    cat <<'EOF'
用法: extract_station_signal_logs.sh [日志文件或目录] [选项]

选项:
  --sta-code CODE       7 位 topCode 或完整 staCode，默认 092576403
  --date YYYY-MM-DD     仅扫描文件名含 .YYYY-MM-DD. 的日志，例如 2026-08-17
  -o, --output FILE     输出文件，默认写入日志目录下的 signal_<staCode>.log
  --contains TEXT       只保留包含关键词的行，可重复使用
  --with-line-number    输出原日志文件名和行号
  -h, --help            显示帮助
EOF
}

while (($# > 0)); do
    case "$1" in
        --sta-code)
            station_code="${2:?--sta-code 缺少参数}"
            shift 2
            ;;
        --date)
            log_date="${2:?--date 缺少参数}"
            shift 2
            ;;
        -o|--output)
            output_file="${2:?--output 缺少参数}"
            shift 2
            ;;
        --contains)
            keywords+=("${2:?--contains 缺少参数}")
            shift 2
            ;;
        --with-line-number)
            with_line_number=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        -* )
            echo "未知选项: $1" >&2
            usage >&2
            exit 2
            ;;
        *)
            log_path="$1"
            shift
            ;;
    esac
done

if [[ -n "$log_date" && ! "$log_date" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]]; then
    echo "日期格式无效: $log_date（应为 YYYY-MM-DD，例如 2026-08-17）" >&2
    exit 2
fi

if [[ -d "$log_path" ]]; then
    output_file="${output_file:-$log_path/signal_${station_code}.log}"
    if [[ -n "$log_date" ]]; then
        # 只匹配 service.2026-08-17.6.log / service.2026-08-17.6.log.gz 等日期轮转文件。
        mapfile -d '' log_files < <(
            find "$log_path" -maxdepth 1 -type f -name "*.${log_date}.*.log*" ! -name 'signal_*.log' -print0 | sort -z
        )
    else
        mapfile -d '' log_files < <(
            find "$log_path" -maxdepth 1 -type f -name '*.log*' ! -name 'signal_*.log' -print0 | sort -z
        )
    fi
elif [[ -f "$log_path" ]]; then
    output_file="${output_file:-$(dirname "$log_path")/signal_${station_code}.log}"
    log_files=("$log_path")
else
    echo "日志路径不存在: $log_path" >&2
    exit 1
fi

if ((${#log_files[@]} == 0)); then
    echo "没有找到日志文件: $log_path${log_date:+（日期: $log_date）}" >&2
    exit 1
fi

if [[ -n "$log_date" ]]; then
    echo "日期筛选: $log_date，共找到 ${#log_files[@]} 个日志文件" >&2
fi

mkdir -p "$(dirname "$output_file")"
: >"$output_file"

keyword_separator=$'\034'
keyword_text=""
for keyword in "${keywords[@]}"; do
    keyword_text+="${keyword}${keyword_separator}"
done

extract_file() {
    local log_file="$1"
    local source_name="$log_file"
    local temp_output
    local -a reader

    # 日志轮转时，find 列出文件与实际读取之间可能已被删除；跳过即可。
    if [[ ! -r "$log_file" ]]; then
        echo "警告: 日志文件已被轮转或不可读，跳过: $log_file" >&2
        return 0
    fi

    case "$log_file" in
        *.gz) reader=(gzip -cd -- "$log_file") ;;
        *.bz2) reader=(bzip2 -cd -- "$log_file") ;;
        *.xz) reader=(xz -cd -- "$log_file") ;;
        *) reader=(cat -- "$log_file") ;;
    esac
    temp_output=$(mktemp "${output_file}.part.XXXXXX")

    # 先写入临时文件。读取过程中发生轮转/删除时，整份文件丢弃，避免混入半截记录。
    if ! "${reader[@]}" | LC_ALL=C awk \
        -v station_code="$station_code" \
        -v keywords="$keyword_text" \
        -v separator="$keyword_separator" \
        -v source_name="$source_name" \
        -v show_line_number="$with_line_number" '
            BEGIN {
                keyword_count = split(keywords, keyword_list, separator)
                if (keywords == "") keyword_count = 0
            }
            /(stationCode|staCode):[[:space:]]*/ {
                actual_code = $0
                sub(/^.*(stationCode|staCode):[[:space:]]*/, "", actual_code)
                sub(/[[:space:],].*$/, "", actual_code)

                if (length(station_code) == 7) {
                    if (substr(actual_code, 1, 7) != station_code) next
                } else if (actual_code != station_code) {
                    next
                }

                for (keyword_index = 1; keyword_index <= keyword_count; keyword_index++) {
                    if (index($0, keyword_list[keyword_index]) == 0) next
                }
                if (show_line_number) {
                    print source_name ":" FNR ": " $0
                } else {
                    print
                }
            }
            ' >"$temp_output"; then
        echo "警告: 日志文件读取失败或在扫描时被轮转，跳过: $log_file" >&2
        rm -f -- "$temp_output"
        return 0
    fi
    cat -- "$temp_output" >>"$output_file"
    rm -f -- "$temp_output"
}

total_files=${#log_files[@]}
current_file=0
for log_file in "${log_files[@]}"; do
    ((current_file += 1))
    echo "扫描 [${current_file}/${total_files}] $(basename "$log_file")" >&2
    extract_file "$log_file"
done

matched_count=$(wc -l <"$output_file")
matched_count=${matched_count//[[:space:]]/}

echo "提取完成，共 ${matched_count} 行，输出文件: ${output_file}"


'''
./extract_station_signal_logs.sh /home/service-signal-logs/bg/history   --sta-code 0935225   --date 2026-08-17   -o signal_0935225.log
'''
