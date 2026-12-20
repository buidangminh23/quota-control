package com.minhspark.quota;

import android.app.AlarmManager;
import android.app.PendingIntent;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.widget.RemoteViews;
import android.text.SpannableString;
import android.text.style.ForegroundColorSpan;
import android.text.style.StyleSpan;
import android.graphics.Typeface;
import java.time.Instant;
import java.time.ZoneId;
import java.time.format.DateTimeFormatter;
import java.util.Locale;
import org.json.JSONArray;
import org.json.JSONObject;
import org.json.JSONException;

public final class QuotaWidget extends AppWidgetProvider {
    private static final long STALE = 20 * 60000L;
    private static final String TICK = "com.minhspark.quota.TICK";

    public void onReceive(Context context, Intent intent) {
        String action = intent.getAction();
        if (TICK.equals(action) || Intent.ACTION_TIME_CHANGED.equals(action) || Intent.ACTION_TIMEZONE_CHANGED.equals(action)) refresh(context);
        else super.onReceive(context, intent);
    }

    public void onUpdate(Context context, AppWidgetManager manager, int[] ids) { refresh(context); }

    public void onAppWidgetOptionsChanged(Context context, AppWidgetManager manager, int id, Bundle options) { refresh(context); }

    static int refresh(Context context) {
        AppWidgetManager manager = AppWidgetManager.getInstance(context);
        int[] ids = manager.getAppWidgetIds(new ComponentName(context, QuotaWidget.class));
        if (ids.length == 0) return 0;
        JSONObject data;
        try {
            data = new JSONObject(context.getSharedPreferences("quota", 0).getString("data", "{}"));
        } catch (JSONException ignored) { data = new JSONObject(); }
        long now = System.currentTimeMillis();
        long next = Long.MAX_VALUE;
        for (int id : ids) {
            Bundle options = manager.getAppWidgetOptions(id);
            boolean landscape = context.getResources().getConfiguration().orientation == 2;
            int w = options.getInt(landscape ? AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH : AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, 600);
            int h = options.getInt(landscape ? AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT : AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, 170);
            RemoteViews view = new RemoteViews(context.getPackageName(), R.layout.widget);
            next = Math.min(next, render(context, view, data, now, w, h));
            manager.updateAppWidget(id, view);
        }
        AlarmManager alarms = context.getSystemService(AlarmManager.class);
        PendingIntent tick = PendingIntent.getBroadcast(context, 0, new Intent(context, QuotaWidget.class).setAction(TICK), PendingIntent.FLAG_IMMUTABLE);
        alarms.cancel(tick);
        if (next < Long.MAX_VALUE) {
            if (alarms.canScheduleExactAlarms()) alarms.setExact(AlarmManager.RTC, next, tick);
            else alarms.set(AlarmManager.RTC, next, tick);
        }
        return ids.length;
    }

    private static String time(long at, String pattern) {
        return DateTimeFormatter.ofPattern(pattern, Locale.ROOT).withZone(ZoneId.systemDefault()).format(Instant.ofEpochMilli(at));
    }

    private static long render(Context context, RemoteViews view, JSONObject data, long now, int w, int h) {
        long next = Long.MAX_VALUE;
        JSONArray accounts = data.optJSONArray("accounts");
        if (accounts == null) return next;
        String pkg = context.getPackageName();
        view.setViewVisibility(R.id.empty, View.GONE);
        long at = data.optLong("at");
        boolean stale = now >= at + STALE;
        if (!stale) next = at + STALE;
        view.setTextViewText(R.id.updated, (stale ? "Dữ liệu cũ · " : w >= 480 ? "Cập nhật " : "") + time(at, stale ? "HH:mm dd/MM" : "HH:mm"));
        view.setTextColor(R.id.updated, stale ? 0xffffbe77 : 0xffb5c9d8);
        view.setViewVisibility(R.id.title, View.VISIBLE);
        view.setViewVisibility(R.id.timer, View.GONE);
        view.setChronometer(R.id.timer, SystemClock.elapsedRealtime(), null, false);
        view.setTextViewText(R.id.event, "");
        JSONObject free = data.optJSONObject("free");
        long banked = data.optLong("banked");
        boolean announced = free != null && free.optLong("hideAt") > now;
        if (announced || banked > now) {
            long due = announced ? free.optLong("at") : banked;
            long end = announced ? free.optLong("hideAt") : banked;
            next = Math.min(next, end);
            String label = announced ? "Reset free" : "Lượt Claude hết hạn sau";
            if (w < 480) view.setViewVisibility(R.id.title, View.GONE);
            if (due > now) {
                next = Math.min(next, due);
                if (announced && free.optBoolean("estimated")) label += " ~";
                view.setViewVisibility(R.id.timer, View.VISIBLE);
                view.setChronometerCountDown(R.id.timer, true);
                view.setChronometer(R.id.timer, SystemClock.elapsedRealtime() + due - now, null, true);
            } else label += due == 0 ? " · chưa rõ giờ" : " · chờ xác nhận";
            view.setTextViewText(R.id.event, label);
        }
        view.removeAllViews(R.id.rows);
        for (int i = 0; i < accounts.length(); i++) {
            JSONObject account = accounts.optJSONObject(i);
            RemoteViews row = new RemoteViews(pkg, R.layout.account);
            boolean claude = "claude".equals(account.optString("brand"));
            row.setImageViewResource(R.id.mark, claude ? R.drawable.claude : R.drawable.openai);
            row.setTextViewText(R.id.brand, claude ? "Claude" : "ChatGPT");
            row.setTextColor(R.id.brand, claude ? 0xffffa47e : 0xff5be2be);
            if (w < 525) row.setViewVisibility(R.id.brand, View.GONE);
            row.setTextViewText(R.id.name, account.optString("name"));
            row.setTextViewText(R.id.plan, account.optString("plan"));
            if (w < 450 || h < 155) row.setTextViewTextSize(R.id.name, 1, 11);
            JSONArray limits = account.optJSONArray("limits");
            row.removeAllViews(R.id.metrics);
            for (int j = 0; j < Math.max(3, limits.length()); j++) {
                RemoteViews item = new RemoteViews(pkg, R.layout.metric);
                JSONObject limit = limits.optJSONObject(j);
                if (limit == null) {
                    item.setViewVisibility(R.id.restore, View.GONE);
                    row.addView(R.id.metrics, item);
                    continue;
                }
                long restore = limit.optLong("at");
                boolean waiting = restore > 0 && restore <= now;
                if (restore > now) next = Math.min(next, restore);
                String prefix = limit.optString("label") + "  ";
                String unit = limit.optString("unit");
                String value = waiting ? "—" : limit.optString("left") + unit;
                SpannableString text = new SpannableString(prefix + value);
                int left = limit.optInt("left");
                int color = waiting || unit.isEmpty() ? 0xffe2edf7 : left <= 10 ? 0xffff917e : left <= 25 ? 0xffffd079 : 0xff73e6bf;
                text.setSpan(new ForegroundColorSpan(color), prefix.length(), text.length(), 0);
                text.setSpan(new StyleSpan(Typeface.BOLD), prefix.length(), text.length(), 0);
                item.setTextViewText(R.id.value, text);
                if (w < 450 || h < 155) item.setTextViewTextSize(R.id.value, 1, 11);
                if (restore > 0) item.setTextViewText(R.id.restore, waiting ? "Chờ cập nhật" : "↻ " + time(restore, "HH:mm dd/MM"));
                else item.setViewVisibility(R.id.restore, View.GONE);
                row.addView(R.id.metrics, item);
            }
            view.addView(R.id.rows, row);
        }
        return next;
    }
}
