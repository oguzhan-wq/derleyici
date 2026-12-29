package net.tezgah.ornek;
import android.app.Activity;
import android.os.Bundle;
import android.widget.TextView;
public final class MainActivity extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        TextView label = new TextView(this);
        label.setText("Tezgâh: Android örneği çalıştı.");
        label.setTextSize(22);
        label.setPadding(32,64,32,24);
        setContentView(label);
    }
}
